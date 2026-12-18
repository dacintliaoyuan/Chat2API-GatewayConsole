//! Slint view models over the instance ledger and service log.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::{FixedOffset, TimeZone};
use serde_json::Value;
pub use um_console::local_um::RequestSource;
use um_console::local_um::{
    scoped_requests, scoped_trend, visit_request_export_rows, RequestExportCoverage,
    RequestExportError,
};

use crate::logs::{parse_log_line, sanitize_text};
use crate::logstream::{DEFAULT_MAX_LINES, DEFAULT_TAIL_BYTES};
use crate::tail::{read_tail_window, TailReadError};

#[derive(Clone, Debug, Default)]
pub struct ExportCancel {
    cancelled: Arc<AtomicBool>,
    processed: Arc<AtomicUsize>,
    notify: Option<async_channel::Sender<()>>,
}

impl ExportCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn with_updates() -> (Self, async_channel::Receiver<()>) {
        let (notify, updates) = async_channel::bounded(1);
        (
            Self {
                notify: Some(notify),
                ..Self::default()
            },
            updates,
        )
    }

    pub fn processed(&self) -> usize {
        self.processed.load(Ordering::Acquire)
    }

    pub(crate) fn report(&self, count: usize) {
        self.processed.store(count, Ordering::Release);
        if let Some(channel) = &self.notify {
            // A pending repaint will see the latest count. Once the page is
            // gone, its export must never block waiting for a UI receiver.
            let _ = channel.try_send(());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportError {
    Cancelled,
    Empty(String),
    Read(String),
    Write(String),
}

impl ExportError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("导出已取消，未创建或覆盖任何文件"),
            Self::Empty(reason) | Self::Read(reason) | Self::Write(reason) => {
                formatter.write_str(reason)
            }
        }
    }
}

impl std::error::Error for ExportError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Today,
    Yesterday,
    Day,
    Week,
    Month,
    All,
}

impl Range {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Day,
            2 => Self::Week,
            3 => Self::Month,
            4 => Self::All,
            5 => Self::Yesterday,
            _ => Self::Today,
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Today | Self::Yesterday => "today",
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::All => "all",
        }
    }

    // 北京时间没有夏令时，复用自然日查询及其小时桶。
    pub(crate) fn query_time(self, now: i64) -> f64 {
        if self == Self::Yesterday {
            now.saturating_sub(86_400_000) as f64
        } else {
            now as f64
        }
    }

    /// The visible range name used in the export copy.
    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "今天",
            Self::Yesterday => "昨天",
            Self::Day => "24 小时",
            Self::Week => "7 天",
            Self::Month => "30 天",
            Self::All => "全部",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Complete,
    Partial,
    Empty,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bucket {
    pub token_kind: AmountKind,
    pub request_kind: AmountKind,
    pub label: String,
    pub tokens: String,
    pub requests: String,
    pub token_count: Option<i64>,
    pub request_count: Option<i64>,
}

/// The numeric signal is separate from its localized presentation. None
/// in the amount itself still denotes unavailable or missing data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmountKind {
    Reported,
    Estimate,
    AtLeast,
}

impl AmountKind {
    fn from_reading(reading: &Value) -> Self {
        match reading["kind"].as_str() {
            Some("estimate") => Self::Estimate,
            Some("atLeast") => Self::AtLeast,
            _ => Self::Reported,
        }
    }

    pub(crate) fn prefix(self) -> &'static str {
        match self {
            Self::Reported => "",
            Self::Estimate => "约 ",
            Self::AtLeast => "≥ ",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelUsage {
    pub token_kind: AmountKind,
    pub request_kind: AmountKind,
    pub model: String,
    pub token_count: Option<i64>,
    pub request_count: Option<i64>,
    pub tokens: String,
    pub requests: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageView {
    pub buckets: Vec<Bucket>,
    pub by_model: Vec<Vec<ModelUsage>>,
    pub token_total: String,
    pub request_total: String,
    pub coverage: Coverage,
    pub message: String,
    /// How many ledger rows the read scanned. Zero means there is no usage to
    /// export even when the range has calendar buckets.
    pub scanned: u64,
}

impl RequestRow {
    pub fn measure(&self, col: usize) -> String {
        match col {
            4 => self.duration_ms.map(|v| format!("{v} ms")),
            5 => self.speed_raw.map(|v| format!("{:.1}", v as f64 / 10.)),
            _ => self.tokens_raw.map(exact_grouped),
        }
        .unwrap_or_else(|| "—".into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestRow {
    pub source: String,
    pub timeline: Vec<(i64, String)>,
    pub stream: Option<bool>,
    pub at_ms: Option<i64>,
    pub first_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    pub speed_raw: Option<i64>,
    pub tokens_raw: Option<i64>,
    pub key: String,
    pub request_id: Option<String>,
    pub at: String,
    pub model: String,
    pub result: String,
    /// Input tokens as the ledger reported them; a missing reading keeps its
    /// reason instead of folding to zero or a bare dash.
    pub input: ReadingView,
    /// Output tokens as the ledger reported them; a missing reading keeps its
    /// reason instead of folding to zero or a bare dash.
    pub output: ReadingView,
    pub duration: String,
    pub first_token: String,
    pub detail: String,
    /// Numeric HTTP status such as `200`; `None` when the response ended
    /// before a status or the ledger did not record one.
    pub http_status: Option<String>,
    /// The error code the gateway wrote (for example `upstream_unavailable`).
    /// Kept separate from the human-readable message.
    pub error_code: Option<String>,
    /// The human-readable error message. Never filled from the code.
    pub error_message: Option<String>,
    pub cache_read: ReadingView,
    pub reasoning: ReadingView,
    /// Why the first-token reading is unavailable; `None` when it is present.
    pub first_token_note: Option<String>,
    pub speed: ReadingView,
    pub speed_basis: String,
    /// `None` when the ledger has no request ID and physical retries cannot be
    /// attached; `Some(empty)` when it recorded the request but no retries.
    pub retries: Option<Vec<RetryStep>>,
}

/// One physical retry step attached to a logical request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryStep {
    pub at: String,
    pub note: String,
}

/// A ledger reading as the detail panel shows it: the formatted amount, or the
/// ledger's reason why no amount exists. Missing values stay distinct from zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadingView {
    pub value: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestSummary {
    pub unknown_count: u64,
    pub cached: String,
    pub shares: Vec<(String, u64)>,
    pub average_ms: Option<i64>,
    pub duration_samples: u64,
    pub token_total: String,
    pub token_input: String,
    pub token_output: String,
    pub request_total: String,
    pub request_failed: String,
    pub request_failed_count: Option<i64>,
    pub cache_hit_rate: String,
    pub speed: String,
    pub speed_note: String,
    pub first_token: String,
    /// The exact token total behind `token_total`'s 亿/万 form; `None` when the
    /// ledger did not report a usable total.
    pub token_total_exact: Option<i64>,
    /// The exact recorded-request total behind `request_total`'s 亿/万 form;
    /// `None` when the ledger did not report a usable total.
    pub request_total_exact: Option<i64>,
}

impl Default for RequestSummary {
    fn default() -> Self {
        Self {
            unknown_count: 0,
            cached: "未报告".into(),
            shares: Vec::new(),
            average_ms: None,
            duration_samples: 0,
            token_total: "—".into(),
            token_input: "—".into(),
            token_output: "—".into(),
            request_total: "—".into(),
            request_failed: "—".into(),
            request_failed_count: None,
            cache_hit_rate: "—".into(),
            speed: "—".into(),
            speed_note: String::new(),
            first_token: "—".into(),
            token_total_exact: None,
            request_total_exact: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetricCard {
    pub label: String,
    pub value: String,
    pub detail: String,
    /// 0 keeps the muted detail ink; 2 marks a real failure count.
    pub detail_tone: i32,
}

impl RequestSummary {
    pub fn diagnostics(&self) -> Vec<MetricCard> {
        let cards = self.cards();
        let mut requests = cards[1].clone();
        requests.label = "请求总数".into();
        requests.detail_tone = 0;
        requests.detail = self
            .request_total_exact
            .map(|n| format!("所选范围 · 共 {}", exact_grouped(n)))
            .unwrap_or_else(|| "所选范围".into());
        let failed = MetricCard {
            label: "失败请求".into(),
            value: self.request_failed.clone(),
            detail: cards[1].detail.clone(),
            detail_tone: cards[1].detail_tone,
        };
        let duration = MetricCard {
            label: "平均耗时".into(),
            value: self
                .average_ms
                .map(|n| format!("{n} ms"))
                .unwrap_or_else(|| "—".into()),
            detail: format!("{} 条有效耗时", self.duration_samples),
            detail_tone: 0,
        };
        vec![
            requests,
            failed,
            duration,
            cards[4].clone(),
            cards[3].clone(),
        ]
    }

    /// The five metric cards the request page shows. Missing values keep the
    /// summary's `—` instead of being folded into zero.
    pub fn cards(&self) -> Vec<MetricCard> {
        let speed = if self.speed == "—" {
            "—".to_string()
        } else {
            format!("{} Token/秒", self.speed)
        };
        // The failure count is the one metric that reads as bad when it is real.
        let failed = self.request_failed_count.is_some_and(|count| count > 0);
        // The value already carries Token/秒; a note that repeats it would print
        // the unit twice, so only the qualifier stays in the detail line.
        let speed_note = self.speed_note.as_str();
        let speed_detail = if speed_note.is_empty() {
            "整次平均，含首字等待"
        } else {
            speed_note.strip_prefix("Token/秒 · ").unwrap_or(speed_note)
        };
        // The value uses 亿/万 so a nine-digit total stays readable; the exact
        // ledger total stays in the detail line and never becomes a made-up zero.
        let token_detail = match self.token_total_exact {
            Some(exact) => format!(
                "入 {} · 出 {} · 共 {}",
                self.token_input,
                self.token_output,
                exact_grouped(exact)
            ),
            None => format!("入 {} · 出 {}", self.token_input, self.token_output),
        };
        let request_detail = match self.request_total_exact {
            Some(exact) => format!("失败 {} · 共 {}", self.request_failed, exact_grouped(exact)),
            None => format!("失败 {}", self.request_failed),
        };
        vec![
            MetricCard {
                label: "Token".into(),
                value: self.token_total.clone(),
                detail: token_detail,
                detail_tone: 3,
            },
            MetricCard {
                label: "请求".into(),
                value: self.request_total.clone(),
                detail: request_detail,
                detail_tone: if failed { 2 } else { 0 },
            },
            MetricCard {
                label: "缓存命中率".into(),
                value: self.cache_hit_rate.clone(),
                detail: "缓存读取 / 输入 Token".into(),
                detail_tone: 3,
            },
            MetricCard {
                label: "输出速度".into(),
                value: speed,
                detail: speed_detail.into(),
                detail_tone: 3,
            },
            MetricCard {
                label: "首字耗时".into(),
                value: self.first_token.clone(),
                detail: "请求开始到首个输出".into(),
                detail_tone: 3,
            },
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelSpeed {
    pub model: String,
    pub requests: String,
    pub output: String,
    pub speed: String,
    pub first_token: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestModelPoint {
    pub model: String,
    pub tokens: Option<i64>,
    pub requests: Option<i64>,
    pub speed: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestPoint {
    pub label: String,
    pub tokens: String,
    pub requests: String,
    pub speed: String,
    pub token_count: Option<i64>,
    pub request_count: Option<i64>,
    pub speed_count: Option<f64>,
    pub models: Vec<RequestModelPoint>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RequestChart {
    pub points: Vec<RequestPoint>,
    pub models: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestPage {
    pub rows: Vec<RequestRow>,
    pub earlier: Option<String>,
    pub coverage: Coverage,
    pub message: String,
    pub summary: RequestSummary,
    pub model_speeds: Vec<ModelSpeed>,
    pub chart: RequestChart,
    /// Models seen anywhere in the selected time window, sorted and deduplicated.
    /// The model dropdown uses these options; the result and search filters do
    /// not shrink them.
    pub models: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestFilters {
    pub source: RequestSource,
    pub range: Range,
    pub model: String,
    pub result: i32,
    pub keyword: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestSnapshot {
    pub filters: RequestFilters,
    pub now: i64,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RequestRead {
    snapshot: RequestSnapshot,
    generation: u64,
}

impl RequestRead {
    pub fn snapshot(&self) -> &RequestSnapshot {
        &self.snapshot
    }

    pub fn load(&self, ledger: &Path) -> RequestPage {
        let RequestSnapshot {
            filters,
            now,
            cursor,
        } = &self.snapshot;
        read_scoped_requests(
            ledger,
            filters.range,
            (!filters.model.is_empty()).then_some(filters.model.as_str()),
            filters.result,
            &filters.keyword,
            cursor.as_deref(),
            *now,
            filters.source,
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RequestReadOutcome {
    Replaced { reset_scroll: bool },
    Appended { added: usize },
    HistoryEnd,
    Failed(String),
}

#[derive(Clone)]
enum RequestChange {
    Replace {
        /// The first page has an empty stack. Its successors have anchors.
        anchors: Vec<String>,
        reset_scroll: bool,
    },
    Append,
}

struct PendingRequest {
    read: RequestRead,
    change: RequestChange,
}

#[derive(Default)]
enum RequestReadState {
    #[default]
    Idle,
    Debouncing,
    Loading(PendingRequest),
    Failed(PendingRequest),
}

struct DisplayedRequests {
    filters: RequestFilters,
    now: i64,
    anchors: Vec<String>,
    page: RequestPage,
    append_cursor: Option<String>,
}

pub struct RequestDetailRead {
    pub row: RequestRow,
    generation: u64,
}

/// Owns the last accepted page, the next read, and the lifetime of open detail.
#[derive(Default)]
pub struct RequestNav {
    displayed: Option<DisplayedRequests>,
    read: RequestReadState,
    generation: u64,
    selected: Option<(String, u64)>,
    detail_generation: u64,
}

impl RequestNav {
    pub fn current_page(&self) -> Option<&RequestPage> {
        self.displayed.as_ref().map(|displayed| &displayed.page)
    }

    pub fn rows(&self) -> &[RequestRow] {
        self.current_page().map_or(&[], |page| page.rows.as_slice())
    }

    pub fn loading_earlier(&self) -> bool {
        matches!(&self.read, RequestReadState::Loading(pending)
            if matches!(pending.change, RequestChange::Append))
    }

    pub fn navigation(&self) -> (bool, bool, bool) {
        match &self.displayed {
            Some(displayed) if matches!(self.read, RequestReadState::Idle) => (
                !displayed.anchors.is_empty(),
                displayed.page.earlier.is_some(),
                displayed.append_cursor.is_some(),
            ),
            _ => (false, false, false),
        }
    }

    pub fn defer_query(&mut self) {
        self.read = RequestReadState::Debouncing;
    }

    pub fn query(&mut self, filters: RequestFilters, now: i64) -> RequestRead {
        self.replace(filters, now, Vec::new(), false)
    }

    pub fn page(&mut self, direction: i32) -> Option<RequestRead> {
        let displayed = self.idle_page()?;
        let mut anchors = displayed.anchors.clone();
        match direction {
            1 => anchors.push(displayed.page.earlier.clone()?),
            -1 => {
                anchors.pop()?;
            }
            _ => return None,
        }
        Some(self.replace(displayed.filters.clone(), displayed.now, anchors, true))
    }

    pub fn refresh(&mut self, now: i64) -> Option<RequestRead> {
        let displayed = self.idle_page()?;
        let beijing_day = |ms: i64| ms.saturating_add(28_800_000).div_euclid(86_400_000);
        let anchors = if matches!(displayed.filters.range, Range::Today | Range::Yesterday)
            && beijing_day(displayed.now) != beijing_day(now)
        {
            Vec::new()
        } else {
            displayed.anchors.clone()
        };
        Some(self.replace(displayed.filters.clone(), now, anchors, false))
    }

    pub fn append(&mut self) -> Option<RequestRead> {
        let displayed = self.idle_page()?;
        let snapshot = RequestSnapshot {
            filters: displayed.filters.clone(),
            now: displayed.now,
            cursor: Some(displayed.append_cursor.clone()?),
        };
        Some(self.start(snapshot, RequestChange::Append))
    }

    pub fn retry(&mut self) -> Option<RequestRead> {
        let RequestReadState::Failed(pending) = &self.read else {
            return None;
        };
        Some(self.start(pending.read.snapshot.clone(), pending.change.clone()))
    }

    /// The old result may still be on screen while a change or retry is pending.
    pub fn applied_filters(&self) -> Option<&RequestFilters> {
        self.displayed.as_ref().map(|page| &page.filters)
    }

    /// Only the last accepted, idle snapshot can start a new export.
    pub fn export_snapshot(&self) -> Option<(RequestFilters, i64)> {
        self.idle_page()
            .map(|page| (page.filters.clone(), page.now))
    }

    /// Exports every matching row of the displayed filter from one ledger
    /// snapshot. A failed or partial read returns its reason instead of a partial
    /// list.
    pub fn export_rows(&self, ledger: &Path) -> (Vec<RequestRow>, Option<String>) {
        match self.export_snapshot() {
            Some((filters, now)) => export_request_rows(ledger, &filters, now),
            None => (
                Vec::new(),
                Some("请等待当前筛选查询成功后再导出".to_string()),
            ),
        }
    }

    pub fn finish(&mut self, read: &RequestRead, page: RequestPage) -> Option<RequestReadOutcome> {
        let pending = match std::mem::take(&mut self.read) {
            RequestReadState::Loading(pending) if pending.read.generation == read.generation => {
                pending
            }
            state => {
                self.read = state;
                return None;
            }
        };
        if page.coverage == Coverage::Unavailable {
            self.read = RequestReadState::Failed(pending);
            return Some(RequestReadOutcome::Failed(page.message));
        }
        Some(match pending.change {
            RequestChange::Replace {
                anchors,
                reset_scroll,
            } => {
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|(key, _)| !page.rows.iter().any(|row| row.key == *key))
                {
                    self.close_detail();
                }
                self.displayed = Some(DisplayedRequests {
                    filters: pending.read.snapshot.filters,
                    now: pending.read.snapshot.now,
                    anchors,
                    append_cursor: page.earlier.clone(),
                    page,
                });
                RequestReadOutcome::Replaced { reset_scroll }
            }
            RequestChange::Append => {
                let displayed = self.displayed.as_mut().expect("append requires a page");
                let rows = &mut displayed.page.rows;
                let mut seen: HashSet<String> = rows.iter().map(|row| row.key.clone()).collect();
                let before = rows.len();
                rows.extend(
                    page.rows
                        .into_iter()
                        .filter(|row| seen.insert(row.key.clone())),
                );
                let added = rows.len() - before;
                displayed.append_cursor = page.earlier.filter(|_| added > 0);
                if added > 0 {
                    RequestReadOutcome::Appended { added }
                } else {
                    RequestReadOutcome::HistoryEnd
                }
            }
        })
    }

    pub fn selected_request(&self) -> Option<&str> {
        self.selected.as_ref().map(|(key, _)| key.as_str())
    }

    pub fn open_detail(&mut self, key: &str) -> Option<RequestDetailRead> {
        let row = self.rows().iter().find(|row| row.key == key)?.clone();
        self.detail_generation = self.detail_generation.wrapping_add(1);
        self.selected = Some((row.key.clone(), self.detail_generation));
        Some(RequestDetailRead {
            row,
            generation: self.detail_generation,
        })
    }

    pub fn close_detail(&mut self) {
        self.selected = None;
    }

    pub fn accepts_detail(&self, read: &RequestDetailRead) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|(_, generation)| *generation == read.generation)
    }

    fn idle_page(&self) -> Option<&DisplayedRequests> {
        if matches!(self.read, RequestReadState::Idle) {
            self.displayed.as_ref()
        } else {
            None
        }
    }

    fn replace(
        &mut self,
        filters: RequestFilters,
        now: i64,
        anchors: Vec<String>,
        reset_scroll: bool,
    ) -> RequestRead {
        let snapshot = RequestSnapshot {
            filters,
            now,
            cursor: anchors.last().cloned(),
        };
        self.start(
            snapshot,
            RequestChange::Replace {
                anchors,
                reset_scroll,
            },
        )
    }

    fn start(&mut self, snapshot: RequestSnapshot, change: RequestChange) -> RequestRead {
        self.generation = self.generation.wrapping_add(1);
        let read = RequestRead {
            snapshot,
            generation: self.generation,
        };
        self.read = RequestReadState::Loading(PendingRequest {
            read: read.clone(),
            change,
        });
        read
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestLogsState {
    NoRequestId,
    InvalidRequestId,
    Missing,
    Empty,
    NoMatch,
    Ready,
    Partial,
    Corrupt,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestLogs {
    pub lines: Vec<String>,
    pub message: String,
    pub state: RequestLogsState,
    damaged_lines: usize,
    empty_file: bool,
    window_truncated: bool,
    line_limit_reached: bool,
    previous_state: Option<RequestLogsState>,
}

impl RequestLogs {
    fn empty(message: impl Into<String>, state: RequestLogsState) -> Self {
        Self {
            lines: Vec::new(),
            message: message.into(),
            state,
            damaged_lines: 0,
            empty_file: false,
            window_truncated: false,
            line_limit_reached: false,
            previous_state: None,
        }
    }

    pub fn can_reread(&self) -> bool {
        !matches!(
            self.state,
            RequestLogsState::NoRequestId | RequestLogsState::InvalidRequestId
        )
    }

    fn scope_note(&self) -> String {
        let mut note =
            "只检查本实例运行日志最近 256 KiB 内最新的 400 条完整行，最多显示最新 20 条匹配。"
                .to_string();
        if self.window_truncated {
            note.push_str("文件较早内容未读取。");
        }
        if self.line_limit_reached {
            note.push_str("较早完整行未读取。");
        }
        note
    }

    fn last_result_state(&self) -> Option<RequestLogsState> {
        self.previous_state
            .filter(|state| Self::is_retained_result(*state))
            .or_else(|| Self::is_retained_result(self.state).then_some(self.state))
    }

    fn is_retained_result(state: RequestLogsState) -> bool {
        matches!(
            state,
            RequestLogsState::Ready
                | RequestLogsState::Partial
                | RequestLogsState::Corrupt
                | RequestLogsState::Empty
                | RequestLogsState::NoMatch
        )
    }

    fn previous_damage_note(&self) -> String {
        match self.last_result_state() {
            Some(RequestLogsState::Partial) if self.damaged_lines > 0 => format!(
                "该数据部分损坏，另有 {} 条完整记录无法解析。",
                self.damaged_lines
            ),
            Some(RequestLogsState::Corrupt) if self.damaged_lines > 0 => format!(
                "该数据全部损坏，{} 条完整记录均无法解析。",
                self.damaged_lines
            ),
            _ => String::new(),
        }
    }

    fn previous_result_note(&self, loading: bool) -> String {
        if !self.lines.is_empty() {
            return format!("当前仍显示上次数据。{}", self.previous_damage_note());
        }
        match self.last_result_state() {
            Some(RequestLogsState::Empty) if self.empty_file => {
                "上次读取结果为空文件，当前没有可显示的旧行。".to_string()
            }
            Some(RequestLogsState::Empty) => {
                "上次读取范围内没有完整记录，当前没有可显示的旧行。".to_string()
            }
            Some(RequestLogsState::NoMatch) => {
                "上次读取没有匹配记录，当前没有可显示的旧行。".to_string()
            }
            Some(RequestLogsState::Partial) => format!(
                "上次读取没有可确认的匹配记录，当前没有可显示的旧行。{}",
                self.previous_damage_note()
            ),
            Some(RequestLogsState::Corrupt) => format!(
                "上次读取结果：{}当前没有可显示的旧行。",
                self.previous_damage_note()
            ),
            _ if loading && self.state == RequestLogsState::Missing => {
                "上次读取时日志尚未生成，当前没有可显示的旧行。".to_string()
            }
            _ if loading && self.state == RequestLogsState::Failed => {
                "上次读取失败，当前没有可显示的旧行。".to_string()
            }
            _ => "当前没有可显示的旧行。".to_string(),
        }
    }

    pub fn as_previous_loading(&self) -> Self {
        let mut previous = self.clone();
        previous.previous_state = self.last_result_state();
        previous.message = format!(
            "正在重新读取。{}{}",
            previous.previous_result_note(true),
            previous.scope_note()
        );
        previous
    }

    pub fn as_previous_after_failure(&self, reason: &str) -> Self {
        let mut previous = self.clone();
        previous.previous_state = self.last_result_state();
        let previous_note = previous.previous_result_note(false);
        previous.state = RequestLogsState::Failed;
        previous.message = format!(
            "本次重新读取失败。{reason} {previous_note}{}",
            previous.scope_note()
        );
        previous
    }

    fn label(&self) -> String {
        if self.previous_state.is_some() && !self.lines.is_empty() {
            return format!("原始日志（{} 条，上次数据）", self.lines.len());
        }
        match self.state {
            RequestLogsState::Ready => format!("原始日志（{} 条）", self.lines.len()),
            RequestLogsState::Partial => {
                format!("原始日志（{} 条可确认）", self.lines.len())
            }
            RequestLogsState::Empty | RequestLogsState::NoMatch => "原始日志（0 条）".to_string(),
            RequestLogsState::NoRequestId
            | RequestLogsState::InvalidRequestId
            | RequestLogsState::Missing
            | RequestLogsState::Corrupt
            | RequestLogsState::Failed => "原始日志".to_string(),
        }
    }
}

pub fn request_id_is_linkable(request_id: Option<&str>) -> bool {
    request_id.is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    })
}

fn text(value: &Value, fallback: &str) -> String {
    sanitize_text(value.as_str().unwrap_or(fallback))
}

fn format_at(value: Option<i64>) -> String {
    let beijing = FixedOffset::east_opt(8 * 3600).expect("valid Beijing UTC offset");
    value
        .and_then(|time| beijing.timestamp_millis_opt(time).single())
        .map(|time| time.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn amount(reading: &Value) -> Option<i64> {
    reading["value"].as_i64().filter(|value| *value >= 0)
}

fn display(reading: &Value) -> String {
    let Some(value) = amount(reading) else {
        return "—".to_string();
    };
    let prefix = AmountKind::from_reading(reading).prefix();
    format!("{prefix}{value}")
}

// The chart axis writes thousands with separators; the token and request totals
// use the same formatter so "3,240,000,000" always pairs with
// "500,000,000" instead of a compact "3.24B". Durations stay ungrouped.
fn amount_display(reading: &Value) -> String {
    let Some(value) = amount(reading) else {
        return "—".to_string();
    };
    let prefix = AmountKind::from_reading(reading).prefix();
    format!("{prefix}{}", grouped(value))
}

/// Large counts use 亿/万 so a nine-digit total does not crowd the cards, the
/// chart axis or the model speed table; small counts stay exact.
fn grouped(value: i64) -> String {
    let magnitude = value.unsigned_abs();
    if magnitude >= 100_000_000 {
        return format!("{} 亿", scaled(value as f64 / 100_000_000.0));
    }
    if magnitude >= 10_000 {
        return format!("{} 万", scaled(value as f64 / 10_000.0));
    }
    exact_grouped(value)
}

/// Thousands separators without 亿/万 scaling, for the exact total in a KPI
/// detail line.
pub(crate) fn exact_grouped(value: i64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn scaled(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    text.to_string()
}

fn float_amount(reading: &Value) -> Option<f64> {
    reading["value"].as_f64().filter(|value| value.is_finite())
}

fn reading_prefix(reading: &Value) -> &'static str {
    match reading["kind"].as_str() {
        Some("estimate") => "约 ",
        Some("atLeast") => "≥ ",
        _ => "",
    }
}

/// One decimal for rates such as tokens/s; missing readings stay `—`.
fn float_display(reading: &Value) -> String {
    let Some(value) = float_amount(reading) else {
        return "—".to_string();
    };
    format!("{}{value:.1}", reading_prefix(reading))
}

fn percent_display(reading: &Value) -> String {
    let Some(value) = float_amount(reading) else {
        return "—".to_string();
    };
    format!("{}{value:.1}%", reading_prefix(reading))
}

fn first_token_display(reading: &Value) -> String {
    // Individual events carry integers, averages may include tenths of a millisecond.
    match float_amount(reading).filter(|value| *value >= 0.) {
        Some(value) => format!("{}{value} ms", reading_prefix(reading)),
        None => "—".to_string(),
    }
}

fn reading_note(reading: &Value) -> Option<String> {
    reading["note"]
        .as_str()
        .map(sanitize_text)
        .filter(|note| !note.is_empty())
}

fn reading_view(reading: &Value) -> ReadingView {
    ReadingView {
        value: amount(reading).map(|value| format!("{}{value}", reading_prefix(reading))),
        note: reading_note(reading),
    }
}

fn rate_view(reading: &Value) -> ReadingView {
    ReadingView {
        value: float_amount(reading).map(|value| format!("{}{value:.1}", reading_prefix(reading))),
        note: reading_note(reading),
    }
}

fn speed_basis_label(basis: &str) -> String {
    match basis {
        "whole_request" => "整次平均，含等待".into(),
        "generation" => "生成阶段实测".into(),
        _ => "口径未知".into(),
    }
}

/// A detail line for a reading. Missing values say 不可用 and keep the ledger's
/// reason; a present value carries its unit and the "already counted in" suffix.
fn reading_line(label: &str, reading: &ReadingView, unit: &str, suffix: &str) -> String {
    match &reading.value {
        Some(value) => format!("{label}  {value}{unit}{suffix}"),
        None => match &reading.note {
            Some(note) => format!("{label}  不可用（{note}）"),
            None => format!("{label}  不可用"),
        },
    }
}

fn http_status_line(row: &RequestRow) -> String {
    match &row.http_status {
        Some(status) => format!("HTTP 状态  {status}"),
        None => "HTTP 状态  不可用（连接在响应前结束或没有记录）".to_string(),
    }
}

fn error_lines(row: &RequestRow) -> String {
    match (&row.error_code, &row.error_message) {
        (Some(code), Some(message)) => format!("错误代码  {code}\n错误信息  {message}"),
        (Some(code), None) => {
            format!("错误代码  {code}\n错误信息  不可用（账本没有记录错误信息）")
        }
        (None, Some(message)) => {
            format!("错误代码  不可用（账本没有记录错误代码）\n错误信息  {message}")
        }
        (None, None) if row.result == "成功" => "无".to_string(),
        (None, None) => {
            "错误代码  不可用（账本没有记录错误代码）\n错误信息  不可用（账本没有记录错误信息）"
                .to_string()
        }
    }
}

fn first_token_line(row: &RequestRow) -> String {
    if row.first_token != "—" {
        return format!("首字耗时  {}", row.first_token);
    }
    match &row.first_token_note {
        Some(note) => format!("首字耗时  不可用（{note}）"),
        None => "首字耗时  不可用".to_string(),
    }
}

fn retry_lines(row: &RequestRow) -> String {
    match &row.retries {
        None => "重试步骤  不可用（缺少 request_id，无法关联物理重试）".to_string(),
        Some(steps) if steps.is_empty() => "重试步骤  没有记录到重试".to_string(),
        Some(steps) => {
            let mut lines = vec!["重试步骤".to_string()];
            lines.extend(
                steps
                    .iter()
                    .map(|step| format!("- {}  {}", step.at, step.note)),
            );
            lines.join("\n")
        }
    }
}

fn coverage(value: &Value, empty: bool, empty_message: &str) -> (Coverage, String) {
    match value["status"].as_str() {
        Some("ok") if empty => (Coverage::Empty, empty_message.to_string()),
        Some("ok") => (Coverage::Complete, String::new()),
        Some("partial") => (
            Coverage::Partial,
            text(&value["note"], "仅显示可读取的记录"),
        ),
        Some("missing") => (
            Coverage::Empty,
            "尚未生成本实例账本。发送模型请求后可查看记录。".into(),
        ),
        _ => (
            Coverage::Unavailable,
            text(&value["note"], "无法读取本实例账本"),
        ),
    }
}

pub fn read_usage(ledger: &Path, range: Range, now_ms: i64) -> UsageView {
    scoped_usage(ledger, range, now_ms, RequestSource::All)
}
pub fn scoped_usage(ledger: &Path, range: Range, now_ms: i64, source: RequestSource) -> UsageView {
    match scoped_trend(ledger, range.key(), range.query_time(now_ms), source) {
        Ok(value) => usage_view(&value),
        Err(error) => usage_failure(&error.to_string()),
    }
}

pub(crate) fn usage_view(value: &Value) -> UsageView {
    let rows = value["buckets"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let (coverage, message) = coverage(
        &value["coverage"],
        value["coverage"]["scanned"].as_u64() == Some(0),
        "所选时间没有已记录的模型请求。",
    );
    let buckets = rows
        .iter()
        .map(|row| Bucket {
            token_kind: AmountKind::from_reading(&row["tokens"]),
            request_kind: AmountKind::from_reading(&row["requests"]),
            label: text(&row["label"], "—"),
            tokens: amount_display(&row["tokens"]),
            requests: amount_display(&row["requests"]),
            token_count: amount(&row["tokens"]),
            request_count: amount(&row["requests"]),
        })
        .collect();
    let by_model = rows
        .iter()
        .map(|row| {
            row["models"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|model| ModelUsage {
                    token_kind: AmountKind::from_reading(&model["tokens"]),
                    request_kind: AmountKind::from_reading(&model["requests"]),
                    model: text(&model["model"], "未知模型"),
                    token_count: amount(&model["tokens"]),
                    request_count: amount(&model["requests"]),
                    tokens: amount_display(&model["tokens"]),
                    requests: amount_display(&model["requests"]),
                })
                .collect()
        })
        .collect();
    UsageView {
        buckets,
        by_model,
        token_total: amount_display(&value["total"]["tokens"]),
        request_total: amount_display(&value["total"]["requests"]),
        coverage,
        message,
        scanned: value["coverage"]["scanned"].as_u64().unwrap_or(0),
    }
}

pub(crate) fn usage_failure(error: &str) -> UsageView {
    UsageView {
        buckets: Vec::new(),
        by_model: Vec::new(),
        token_total: "—".into(),
        request_total: "—".into(),
        coverage: Coverage::Unavailable,
        message: format!("无法读取选定时间的用量：{error}"),
        scanned: 0,
    }
}

/// Writes the selected range's usage as CSV to the user-chosen path. A legal
/// empty range and an unreadable ledger are refused with their own reason, so the
/// caller never reports a successful export with no rows.
pub fn export_usage_csv(
    ledger: &Path,
    range: Range,
    now_ms: i64,
    path: &Path,
) -> Result<String, String> {
    export_usage_csv_with_cancel(ledger, range, now_ms, path, &ExportCancel::default())
        .map_err(|error| error.to_string())
}

pub fn export_usage_csv_with_cancel(
    ledger: &Path,
    range: Range,
    now_ms: i64,
    path: &Path,
    cancel: &ExportCancel,
) -> Result<String, ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let view = read_usage(ledger, range, now_ms);
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    if view.coverage == Coverage::Unavailable {
        return Err(ExportError::Read(view.message));
    }
    if view.coverage == Coverage::Empty || view.scanned == 0 || view.buckets.is_empty() {
        return Err(ExportError::Empty(format!(
            "{}没有可导出的用量",
            range.label()
        )));
    }
    if view.coverage == Coverage::Partial {
        return Err(ExportError::Read(format!(
            "用量记录不完整，未导出：{}",
            crate::logs::diagnostic_text(&view.message)
        )));
    }
    cancel.report(view.buckets.len());
    let mut csv = String::from("时间,Token,请求数\n");
    for bucket in &view.buckets {
        csv.push_str(&format!(
            "{},{},{}\n",
            csv_field(&bucket.label),
            bucket
                .token_count
                .map_or_else(String::new, |value| value.to_string()),
            bucket
                .request_count
                .map_or_else(String::new, |value| value.to_string()),
        ));
    }
    let path = write_export_with_cancel(path, csv.as_bytes(), cancel)?;
    Ok(format!(
        "已导出{}的 {} 个时段到 {}",
        range.label(),
        view.buckets.len(),
        path.display()
    ))
}

/// Export every matching row from one fixed ledger snapshot.
pub fn export_request_rows(
    ledger: &Path,
    filters: &RequestFilters,
    now: i64,
) -> (Vec<RequestRow>, Option<String>) {
    match export_request_rows_with_cancel(ledger, filters, now, &ExportCancel::default()) {
        Ok(rows) => (rows, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    }
}

pub fn export_request_rows_with_cancel(
    ledger: &Path,
    filters: &RequestFilters,
    now: i64,
    cancel: &ExportCancel,
) -> Result<Vec<RequestRow>, ExportError> {
    collect_export_request_rows(ledger, filters, now, cancel, |_| Ok(()))
}

fn collect_export_request_rows(
    ledger: &Path,
    filters: &RequestFilters,
    now: i64,
    cancel: &ExportCancel,
    mut on_row: impl FnMut(&RequestRow) -> Result<(), ExportError>,
) -> Result<Vec<RequestRow>, ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let model = (!filters.model.is_empty()).then_some(filters.model.as_str());
    let result = crate::config::RequestResult::from_index(filters.result).key();
    let mut rows = Vec::new();
    let mut reported = 0usize;
    let outcome = visit_request_export_rows(
        ledger,
        filters.range.key(),
        model,
        result,
        &filters.keyword,
        filters.range.query_time(now),
        filters.source,
        |value| {
            if cancel.is_cancelled() {
                return Err(ExportError::Cancelled);
            }
            let row = request_row(&value);
            on_row(&row)?;
            rows.push(row);
            if rows.len() - reported >= 60 {
                reported = rows.len();
                cancel.report(reported);
            }
            Ok(())
        },
    );
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let coverage = match outcome {
        Ok(coverage) => coverage,
        Err(RequestExportError::Query(error)) => {
            return Err(ExportError::Read(format!(
                "导出未完成：{}",
                crate::logs::diagnostic_text(&format!("无法读取所选请求：{error}"))
            )));
        }
        Err(RequestExportError::Visit(error)) => return Err(error),
    };
    match coverage {
        RequestExportCoverage::Complete | RequestExportCoverage::Missing => {
            if reported != rows.len() || rows.is_empty() {
                cancel.report(rows.len());
            }
            Ok(rows)
        }
        RequestExportCoverage::Partial(note) | RequestExportCoverage::Unavailable(note) => {
            Err(ExportError::Read(format!(
                "导出未完成：{}",
                crate::logs::diagnostic_text(&note)
            )))
        }
    }
}

/// Writes through a private file in the destination directory, then publishes it
/// without replacing an existing export or an unrelated user file. The final path
/// never contains a partial write.
pub fn write_export(path: &Path, bytes: &[u8]) -> Result<std::path::PathBuf, String> {
    write_export_with_cancel(path, bytes, &ExportCancel::default())
        .map_err(|error| error.to_string())
}

pub fn write_export_with_cancel(
    path: &Path,
    bytes: &[u8],
    cancel: &ExportCancel,
) -> Result<std::path::PathBuf, ExportError> {
    use std::io::Write;
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)
        .map_err(|e| ExportError::Write(format!("创建导出目录失败：{e}")))?;
    let mut staged = tempfile::Builder::new()
        .prefix(".um-export-")
        .tempfile_in(dir)
        .map_err(|e| ExportError::Write(format!("创建导出临时文件失败：{e}")))?;
    for chunk in bytes.chunks(64 * 1024) {
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        staged
            .write_all(chunk)
            .map_err(|e| ExportError::Write(format!("写入导出临时文件失败：{e}")))?;
    }
    staged
        .flush()
        .map_err(|e| ExportError::Write(format!("刷新导出临时文件失败：{e}")))?;
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    for n in 0..10000 {
        let candidate = if n == 0 {
            path.to_owned()
        } else {
            dir.join(format!(
                "{}-{n}.{}",
                path.file_stem().unwrap_or_default().to_string_lossy(),
                path.extension().unwrap_or_default().to_string_lossy()
            ))
        };
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        match staged.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                staged = error.file;
            }
            Err(error) => {
                return Err(ExportError::Write(format!(
                    "提交导出文件失败：{}",
                    error.error
                )))
            }
        }
    }
    Err(ExportError::Write("导出文件重名过多，请更改目录".into()))
}

/// Writes the displayed request rows as CSV to the given path. An empty list is
/// refused instead of writing a header-only file.
pub fn export_requests_csv(rows: &[RequestRow], path: &Path) -> Result<String, String> {
    export_requests_csv_with_cancel(rows, path, &ExportCancel::default())
        .map_err(|error| error.to_string())
}

pub fn export_requests_csv_with_cancel(
    rows: &[RequestRow],
    path: &Path,
    cancel: &ExportCancel,
) -> Result<String, ExportError> {
    if cancel.is_cancelled() {
        return Err(ExportError::Cancelled);
    }
    if rows.is_empty() {
        return Err(ExportError::Empty("没有可导出的请求".to_string()));
    }
    let mut csv = String::from("时间,模型,结果,首字耗时,请求 ID\n");
    for row in rows {
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        csv.push_str(&format!(
            "{},{},{},{},{}\n",
            csv_field(&row.at),
            csv_field(&crate::logs::diagnostic_text(&row.model)),
            csv_field(&row.result),
            csv_field(&row.first_token),
            csv_field(&crate::logs::diagnostic_text(
                row.request_id.as_deref().unwrap_or("")
            )),
        ));
    }
    let path = write_export_with_cancel(path, csv.as_bytes(), cancel)?;
    Ok(format!(
        "已导出当前筛选 {} 条请求到 {}",
        rows.len(),
        path.display()
    ))
}

fn csv_field(text: &str) -> String {
    if text.trim_start().starts_with(['=', '+', '-', '@']) {
        return format!("\"'{}\"", text.replace('"', "\"\""));
    }
    if text.chars().any(|ch| matches!(ch, ',' | '"' | '\n' | '\r')) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// Keeps the last good chart when a refresh cannot read the ledger. The status
/// still says the refresh failed, so stale points are never presented as fresh.
pub fn keep_previous_on_failure(previous: &UsageView, next: UsageView) -> UsageView {
    if next.coverage != Coverage::Unavailable || previous.buckets.is_empty() {
        return next;
    }
    UsageView {
        buckets: previous.buckets.clone(),
        by_model: previous.by_model.clone(),
        token_total: previous.token_total.clone(),
        request_total: previous.request_total.clone(),
        coverage: Coverage::Unavailable,
        message: format!("刷新失败：{}", next.message),
        scanned: previous.scanned,
    }
}

pub fn read_requests(
    ledger: &Path,
    range: Range,
    model: Option<&str>,
    result_index: i32,
    search: &str,
    cursor: Option<&str>,
    now_ms: i64,
) -> RequestPage {
    read_scoped_requests(
        ledger,
        range,
        model,
        result_index,
        search,
        cursor,
        now_ms,
        RequestSource::All,
    )
}
pub fn read_scoped_requests(
    ledger: &Path,
    range: Range,
    model: Option<&str>,
    result_index: i32,
    search: &str,
    cursor: Option<&str>,
    now_ms: i64,
    source: RequestSource,
) -> RequestPage {
    let result = crate::config::RequestResult::from_index(result_index).key();
    let model = model.filter(|model| !model.is_empty());
    let value = match scoped_requests(
        ledger,
        range.key(),
        model,
        result,
        search,
        cursor,
        60,
        range.query_time(now_ms),
        source,
    ) {
        Ok(value) => value,
        Err(error) => {
            return RequestPage {
                rows: Vec::new(),
                earlier: None,
                coverage: Coverage::Unavailable,
                message: format!("无法读取所选请求：{error}"),
                summary: RequestSummary::default(),
                model_speeds: Vec::new(),
                chart: RequestChart::default(),
                models: Vec::new(),
            };
        }
    };
    let page = &value["page"];
    let rows = page["rows"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    // An empty page says which empty it is: a filter that matched nothing or a
    // time window with no requests at all.
    let filtered = model.is_some() || result_index != 0 || !search.is_empty();
    let empty_message = if filtered {
        "没有符合条件的请求。"
    } else {
        "所选时间没有请求记录。"
    };
    let (coverage, message) = coverage(&page["coverage"], rows.is_empty(), empty_message);
    let mut models = value["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|model| text(model, ""))
        .collect::<Vec<_>>();
    // Keep the active model visible even when the selected window has no row
    // for it; the empty result then explains the filter instead of showing a
    // dropdown that silently disagrees with the rows.
    if let Some(model) = model {
        if !models.iter().any(|candidate| candidate == model) {
            models.push(model.to_string());
            models.sort();
        }
    }
    RequestPage {
        rows: rows.iter().map(request_row).collect(),
        earlier: page["earlier"].as_str().map(str::to_owned),
        coverage,
        message,
        summary: request_summary(&value["summary"], &value["modelSpeeds"]),
        model_speeds: value["modelSpeeds"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(model_speed)
            .collect(),
        chart: request_chart(&value),
        models,
    }
}

pub(crate) fn request_summary(value: &Value, models: &Value) -> RequestSummary {
    let count = |name: &str| {
        value["requests"]["counts"][name]
            .as_u64()
            .unwrap_or_default()
    };
    let mut shares: Vec<_> = models
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some((
                m["model"].as_str()?.to_owned(),
                m["requests"]["value"].as_u64()?,
            ))
        })
        .collect();
    shares.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let cache = &value["cache"]["read"];
    RequestSummary {
        shares,
        unknown_count: count("unknown"),
        cached: if amount(cache).is_some() {
            amount_display(cache)
        } else {
            "未报告".into()
        },
        average_ms: value["averageDurationMs"].as_i64(),
        duration_samples: value["durationSamples"].as_u64().unwrap_or(0),
        token_total: amount_display(&value["tokens"]["total"]),
        token_input: amount_display(&value["tokens"]["input"]),
        token_output: amount_display(&value["tokens"]["output"]),
        request_total: amount_display(&value["requests"]["recorded"]),
        request_failed: amount_display(&value["requests"]["failed"]),
        request_failed_count: amount(&value["requests"]["failed"]),
        cache_hit_rate: percent_display(&value["cache"]["hitRate"]),
        speed: float_display(&value["speed"]["value"]),
        speed_note: text(&value["speed"]["coverage"]["note"], ""),
        first_token: first_token_display(&value["firstTokenMs"]),
        token_total_exact: amount(&value["tokens"]["total"]),
        request_total_exact: amount(&value["requests"]["recorded"]),
    }
}

fn model_speed(row: &Value) -> ModelSpeed {
    ModelSpeed {
        model: text(&row["model"], "未知模型"),
        requests: amount_display(&row["requests"]),
        output: amount_display(&row["output"]),
        speed: float_display(&row["speed"]),
        first_token: first_token_display(&row["firstTokenMs"]),
    }
}

fn request_chart(value: &Value) -> RequestChart {
    let points = value["buckets"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|row| RequestPoint {
            label: text(&row["label"], "—"),
            tokens: amount_display(&row["tokens"]),
            requests: amount_display(&row["requests"]),
            speed: float_display(&row["speed"]),
            token_count: amount(&row["tokens"]),
            request_count: amount(&row["requests"]),
            speed_count: float_amount(&row["speed"]),
            models: row["models"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|model| RequestModelPoint {
                    model: text(&model["model"], "未知模型"),
                    tokens: amount(&model["tokens"]),
                    requests: amount(&model["requests"]),
                    speed: float_amount(&model["speed"]),
                })
                .collect(),
        })
        .collect();
    RequestChart {
        points,
        models: value["splitModels"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|model| text(model, ""))
            .collect(),
    }
}

fn request_row(row: &Value) -> RequestRow {
    let duration = display(&row["durationMs"]);
    let duration = if duration == "—" {
        duration
    } else {
        format!("{duration} ms")
    };
    let result = match row["result"].as_str() {
        Some("success") => "成功",
        Some("failed") => "失败",
        Some("truncated") => "截断",
        Some("client_disconnected") => "客户端断开",
        Some("cancelled") => "已取消",
        _ => "未知",
    };
    let note = text(&row["resultNote"], "未知");
    let retries = row["retries"].as_array().map(Vec::len);
    let detail = match retries {
        Some(count) => format!("{note}\n已关联的物理重试 {count} 次"),
        None => note,
    };
    let first_token = first_token_display(&row["firstTokenMs"]);
    let first_token_note = if first_token == "—" {
        reading_note(&row["firstTokenMs"])
    } else {
        None
    };
    RequestRow {
        source: match row["requestSource"].as_str() {
            Some("daily") => "日常调用",
            Some("speed_test") => "模型测速",
            Some("context_probe") => "上下文探测",
            _ => "来源未知",
        }
        .into(),
        timeline: row["timeline"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|step| Some((step[0].as_i64()?, step[1].as_str()?.to_owned())))
            .collect(),
        stream: row["stream"].as_bool(),
        at_ms: row["at"].as_i64(),
        first_ms: row["firstTokenMs"]["value"]
            .as_f64()
            .map(|v| v.round() as i64),
        duration_ms: amount(&row["durationMs"]),
        speed_raw: row["speed"]["value"]
            .as_f64()
            .map(|v| (v * 10.).round() as i64),
        tokens_raw: amount(&row["input"])
            .zip(amount(&row["output"]))
            .and_then(|(a, b)| a.checked_add(b)),
        key: text(&row["key"], ""),
        request_id: row["requestId"].as_str().map(str::to_string),
        at: format_at(row["at"].as_i64()),
        model: text(&row["model"], "未知模型"),
        result: result.into(),
        input: reading_view(&row["input"]),
        output: reading_view(&row["output"]),
        duration,
        first_token,
        detail,
        http_status: row["httpStatus"].as_i64().map(|status| status.to_string()),
        error_code: row["error"]["code"]
            .as_str()
            .map(sanitize_text)
            .filter(|code| !code.is_empty()),
        error_message: row["error"]["message"]
            .as_str()
            .map(sanitize_text)
            .filter(|message| !message.is_empty()),
        cache_read: reading_view(&row["cacheRead"]),
        reasoning: reading_view(&row["reasoning"]),
        first_token_note,
        speed: rate_view(&row["speed"]),
        speed_basis: speed_basis_label(row["speedBasis"].as_str().unwrap_or("")),
        retries: row["retries"].as_array().map(|steps| {
            steps
                .iter()
                .map(|step| RetryStep {
                    at: format_at(step["at"].as_i64()),
                    note: text(&step["note"], ""),
                })
                .collect()
        }),
    }
}

pub fn read_request_logs(
    service_log: &Path,
    request_id: Option<&str>,
    _now_ms: i64,
) -> RequestLogs {
    if request_id.is_none() {
        return RequestLogs::empty(
            "这条账本记录没有可关联的请求 ID。",
            RequestLogsState::NoRequestId,
        );
    }
    let Some(id) = request_id.filter(|_| request_id_is_linkable(request_id)) else {
        return RequestLogs::empty(
            "请求 ID 格式无效，无法关联本实例运行日志。",
            RequestLogsState::InvalidRequestId,
        );
    };
    let window = match read_tail_window(service_log, DEFAULT_TAIL_BYTES) {
        Ok(window) => window,
        Err(error) => {
            let state = if matches!(error, TailReadError::Missing) {
                RequestLogsState::Missing
            } else {
                RequestLogsState::Failed
            };
            return RequestLogs::empty(error.user_message(), state);
        }
    };

    let mut content_lines = 0usize;
    let mut readable_lines = 0usize;
    let mut damaged_lines = 0usize;
    let mut lines = Vec::new();
    let mut line_limit_reached = false;
    for (index, raw) in window
        .bytes
        .rsplit(|byte| *byte == b'\n')
        .skip(1)
        .enumerate()
    {
        if index == DEFAULT_MAX_LINES {
            line_limit_reached = true;
            break;
        }
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        content_lines += 1;
        let Ok(line) = std::str::from_utf8(raw) else {
            damaged_lines += 1;
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            damaged_lines += 1;
            continue;
        };
        readable_lines += 1;
        if value["request_id"].as_str() != Some(id) {
            continue;
        }
        if lines.len() == 20 {
            continue;
        }
        let entry = parse_log_line(line);
        lines.push(format!("{}  {}", format_at(entry.at), entry.text));
    }

    let (state, status) = if content_lines == 0 {
        (
            RequestLogsState::Empty,
            "最近读取窗口内还没有完整记录。".to_string(),
        )
    } else if readable_lines == 0 && damaged_lines > 0 {
        (
            RequestLogsState::Corrupt,
            format!(
                "该数据全部损坏，读取范围内的 {damaged_lines} 条完整记录均无法解析，暂时无法确认是否匹配。"
            ),
        )
    } else if damaged_lines > 0 && lines.is_empty() {
        (
            RequestLogsState::Partial,
            format!(
                "读取窗口内有 {readable_lines} 条可解析完整记录，其中没有匹配。该数据部分损坏，另有 {damaged_lines} 条完整记录无法解析，结果可能不完整。"
            ),
        )
    } else if damaged_lines > 0 {
        (
            RequestLogsState::Partial,
            format!(
                "读取到 {} 条可确认的匹配记录。该数据部分损坏，另有 {damaged_lines} 条完整记录无法解析，结果可能不完整。",
                lines.len()
            ),
        )
    } else if lines.is_empty() {
        (
            RequestLogsState::NoMatch,
            "最近读取范围内没有匹配记录。".to_string(),
        )
    } else {
        (
            RequestLogsState::Ready,
            format!("读取到 {} 条匹配记录。", lines.len()),
        )
    };
    let mut logs = RequestLogs {
        lines,
        message: status,
        state,
        damaged_lines,
        empty_file: !window.window_truncated && window.bytes.is_empty(),
        window_truncated: window.window_truncated,
        line_limit_reached,
        previous_state: None,
    };
    logs.message.push_str(&logs.scope_note());
    logs
}

/// One request's detail panel: the sectioned body plus the raw log disclosure.
/// `logs` is `None` while the matching service events are still being read; the
/// log text only ever includes the sanitized lines already filtered by
/// [`read_request_logs`]. The request ID stays out of the body: the panel header
/// already shows and copies it, so the body never repeats it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RequestDetail {
    pub body: String,
    pub log_label: String,
    pub log_note: String,
    pub log_text: String,
}

// One rule between the detail body's sections: the monospace TextEdit cannot
// bold a heading, so a full-width line carries the section boundary instead.
const SECTION_RULE: &str = "────────────";

pub fn request_detail(row: &RequestRow, logs: Option<&RequestLogs>) -> RequestDetail {
    // 错误 comes right after 结果: the detail panel's first screen must answer
    // "did it work and why not" before the duration and token readings, which
    // sat below the fold in the old 结果 → 耗时 → Token → 错误 order.
    // A ledger result note that repeats the error message is drawn only once, in
    // 错误; a distinct note keeps its own 结果说明 line.
    let mut note_lines = row.detail.lines();
    let result_note = note_lines.next().unwrap_or("");
    let result_detail = if row.error_message.as_deref() == Some(result_note) {
        note_lines.collect::<Vec<_>>().join("\n")
    } else {
        row.detail.clone()
    };
    let result_section = if result_detail.is_empty() {
        String::new()
    } else {
        format!("  结果说明  {result_detail}\n")
    };
    let mut body = format!(
        "结果\n  时间  {}\n  结果  {}\n  模型  {}\n  {}\n{}{}\n\n{}\n错误\n{}\n\n{}\n耗时\n  {}\n  {}\n  {}\n  {}\n\n{}\nToken\n  {}\n  {}\n  {}\n  {}",
        row.at,
        row.result,
        row.model,
        http_status_line(row),
        result_section,
        indent(&retry_lines(row)),
        SECTION_RULE,
        indent(&error_lines(row)),
        SECTION_RULE,
        row.duration,
        first_token_line(row),
        reading_line("速度", &row.speed, " Token/秒", ""),
        format!("速度口径  {}", row.speed_basis),
        SECTION_RULE,
        reading_line("输入", &row.input, " Token", ""),
        reading_line("输出", &row.output, " Token", ""),
        reading_line("缓存读取", &row.cache_read, " Token", "（已含在输入中）"),
        reading_line("思考 Token", &row.reasoning, "", "（已计入输出）"),
    );
    body.push_str(&format!("\n请求来源  {}", row.source));
    let delivery = match row.stream {
        Some(true) => "流式",
        Some(false) => "非流式",
        None => "未知",
    };
    body.push_str(&format!("\n\n请求方式  {delivery}\n请求时间线"));
    let mut events = row.timeline.clone();
    events.sort_by_key(|e| e.0);
    if events.is_empty() {
        body.push_str("\n  账本没有阶段记录");
    }
    for (at, stage) in events {
        let name = match stage.as_str() {
            "received" => "收到请求",
            "sent" => "发往上游",
            "first_token" => "收到首个 Token",
            "retry" => "重试",
            "queued" => "排队等待",
            "reauth" => "重新登录",
            "finished" => "请求结束",
            _ => continue,
        };
        body.push_str(&format!(
            "\n  {}.{:03}  {name}",
            format_at(Some(at)),
            at.rem_euclid(1000)
        ));
    }
    let (log_label, log_note, log_text) = match logs {
        Some(logs) => (logs.label(), logs.message.clone(), logs.lines.join("\n")),
        None => (
            "原始日志".to_string(),
            "正在读取关联运行日志…".to_string(),
            String::new(),
        ),
    };
    RequestDetail {
        body,
        log_label,
        log_note,
        log_text,
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
pub(crate) mod ledger_fixture {
    use serde_json::{json, Value};
    pub(crate) fn sample_time() -> i64 {
        let text = "2026-11-20T19:00:00+08:00";
        chrono::DateTime::parse_from_rfc3339(text)
            .expect("timestamp")
            .timestamp_millis()
    }

    pub(crate) fn ledger_row(
        at: &str,
        status: &str,
        model: &str,
        source: Option<&str>,
        request_id: u64,
        (input, output): (u64, u64),
    ) -> Value {
        let mut row = json!({
            "time": at,
            "service": "chat2api",
            "model": model,
            "stream": false,
            "status": status,
            "input_tokens": input,
            "output_tokens": output,
            "cached_input_tokens": 0,
            "cache_report_status": "reported",
            "reasoning_tokens": 0,
            "total_tokens": input + output,
            "estimated": false,
            "duration_ms": 1000,
            "usage_source": "upstream",
            "protocol": "chat",
            "key_id": null,
            "request_id": format!("{request_id:032x}"),
            "attribution": "absent",
        });
        if let Some(source) = source {
            row["request_source"] = json!(source);
        }
        row
    }

    pub(crate) fn write_rows(path: &std::path::Path, rows: &[Value]) {
        let content = rows
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        std::fs::write(path, content).expect("write ledger");
    }
}

#[cfg(test)]
mod tests {
    use super::ledger_fixture::{ledger_row, sample_time, write_rows};
    use super::*;
    use serde_json::json;
    use um_console::local_um::{scoped_requests, scoped_trend};

    #[test]
    fn usage_view_reuses_scoped_usage_parsing_and_failure_semantics() {
        let temp = tempfile::tempdir().expect("temp dir");
        let ledger = temp.path().join("usage.jsonl");
        let rows = [
            ledger_row(
                "2026-11-19T23:30:00+08:00",
                "ok",
                "yesterday-daily",
                Some("daily"),
                1,
                (100, 20),
            ),
            ledger_row(
                "2026-11-20T09:00:00+08:00",
                "ok",
                "daily-model",
                Some("daily"),
                2,
                (50, 10),
            ),
            ledger_row(
                "2026-11-20T09:05:00+08:00",
                "ok",
                "speed-model",
                Some("speed_test"),
                3,
                (30, 15),
            ),
            ledger_row(
                "2026-11-20T09:10:00+08:00",
                "ok",
                "probe-model",
                Some("context_probe"),
                4,
                (20, 5),
            ),
            ledger_row(
                "2026-11-20T09:15:00+08:00",
                "ok",
                "legacy-model",
                None,
                5,
                (10, 5),
            ),
            ledger_row(
                "2026-11-20T09:20:00+08:00",
                "upstream_unavailable",
                "failed-model",
                Some("daily"),
                6,
                (40, 0),
            ),
            ledger_row(
                "2026-11-20T09:20:01+08:00",
                "upstream_transient_retried",
                "failed-model",
                Some("daily"),
                6,
                (10, 5),
            ),
        ];
        write_rows(&ledger, &rows);
        let now = sample_time();

        for range in [
            Range::Today,
            Range::Yesterday,
            Range::Day,
            Range::Week,
            Range::Month,
            Range::All,
        ] {
            for source in [
                RequestSource::All,
                RequestSource::Daily,
                RequestSource::Test,
            ] {
                let trend = scoped_trend(&ledger, range.key(), range.query_time(now), source)
                    .expect("scoped trend");
                assert_eq!(
                    usage_view(&trend),
                    scoped_usage(&ledger, range, now, source),
                    "usage view mismatch for {range:?}/{source:?}"
                );
                let requests = scoped_requests(
                    &ledger,
                    range.key(),
                    None,
                    "all",
                    "",
                    None,
                    60,
                    range.query_time(now),
                    source,
                )
                .expect("scoped requests");
                let summary = request_summary(&requests["summary"], &requests["modelSpeeds"]);
                let legacy =
                    read_scoped_requests(&ledger, range, None, 0, "", None, now, source).summary;
                assert_eq!(
                    summary, legacy,
                    "request summary mismatch for {range:?}/{source:?}"
                );
            }
        }

        let yesterday = scoped_usage(&ledger, Range::Yesterday, now, RequestSource::Daily);
        assert_eq!(yesterday.token_total, "120");
        assert_eq!(yesterday.request_total, "1");
        let test = scoped_usage(&ledger, Range::Today, now, RequestSource::Test);
        assert_eq!(test.token_total, "70");
        assert_eq!(test.request_total, "2");
        let daily = read_scoped_requests(
            &ledger,
            Range::Today,
            None,
            0,
            "",
            None,
            now,
            RequestSource::Daily,
        )
        .summary;
        assert_eq!(daily.request_total, "2");
        assert_eq!(daily.request_failed_count, Some(1));
        assert!(daily
            .shares
            .iter()
            .any(|(model, _)| model == "failed-model"));
        assert!(!daily.shares.iter().any(|(model, _)| model == "speed-model"));

        let missing_path = temp.path().join("missing.jsonl");
        let missing_trend = scoped_trend(&missing_path, "today", now as f64, RequestSource::All)
            .expect("missing trend");
        let missing = usage_view(&missing_trend);
        assert_eq!(missing.coverage, Coverage::Empty);
        assert_eq!(missing.token_total, "—");
        assert!(missing.message.contains("尚未生成"), "{}", missing.message);
        assert_eq!(
            missing,
            scoped_usage(&missing_path, Range::Today, now, RequestSource::All)
        );

        let empty_path = temp.path().join("empty.jsonl");
        std::fs::write(&empty_path, "").expect("empty ledger");
        let empty_trend = scoped_trend(&empty_path, "today", now as f64, RequestSource::All)
            .expect("empty trend");
        let empty = usage_view(&empty_trend);
        assert_eq!(empty.coverage, Coverage::Empty);
        assert_eq!(empty.token_total, "0");
        assert_eq!(
            empty,
            scoped_usage(&empty_path, Range::Today, now, RequestSource::All)
        );

        let corrupt_path = temp.path().join("corrupt.jsonl");
        std::fs::write(&corrupt_path, format!("{}\n{{bad JSON\n", rows[1]))
            .expect("corrupt ledger");
        let corrupt_trend = scoped_trend(&corrupt_path, "today", now as f64, RequestSource::All)
            .expect("partial trend");
        let corrupt = usage_view(&corrupt_trend);
        assert_eq!(corrupt.coverage, Coverage::Partial);
        assert!(
            corrupt.token_total.starts_with('≥'),
            "{}",
            corrupt.token_total
        );
        assert!(corrupt.message.contains("坏行"), "{}", corrupt.message);
        assert_eq!(
            corrupt,
            scoped_usage(&corrupt_path, Range::Today, now, RequestSource::All)
        );

        let unreadable = temp.path().join("unreadable.jsonl");
        std::fs::create_dir(&unreadable).expect("unreadable path");
        let unreadable_trend = scoped_trend(&unreadable, "today", now as f64, RequestSource::All)
            .expect("unavailable trend");
        let unreadable_view = usage_view(&unreadable_trend);
        assert_eq!(unreadable_view.coverage, Coverage::Unavailable);
        assert_eq!(unreadable_view.token_total, "—");
        assert_eq!(
            unreadable_view,
            scoped_usage(&unreadable, Range::Today, now, RequestSource::All)
        );

        let failed = usage_failure("synthetic failure");
        assert_eq!(failed.coverage, Coverage::Unavailable);
        assert_eq!(failed.token_total, "—");
        assert_eq!(failed.request_total, "—");
        assert!(failed.buckets.is_empty());
        assert!(failed.by_model.is_empty());
        assert_eq!(failed.message, "无法读取选定时间的用量：synthetic failure");
    }

    #[test]
    fn export_rows_stops_between_rows_when_cancelled() {
        let temp = tempfile::tempdir().expect("temp dir");
        let ledger = temp.path().join("usage.jsonl");
        let mut text = String::new();
        for index in 0..70u64 {
            let row = json!({
                "time": format!(
                    "2026-11-17T10:{:02}:{:02}+08:00",
                    1 + index / 60,
                    index % 60
                ),
                "model": "fixture-model",
                "status": "ok",
                "input_tokens": 10 + index,
                "output_tokens": 2,
                "usage_source": "upstream",
                "duration_ms": 900,
                "request_id": format!("{:032x}", index + 1),
            });
            text.push_str(&row.to_string());
            text.push('\n');
        }
        std::fs::write(&ledger, text).expect("write ledger");
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-17T19:00:00+08:00")
            .expect("timestamp")
            .timestamp_millis();
        let filters = RequestFilters {
            source: RequestSource::All,
            range: Range::Today,
            model: String::new(),
            result: 0,
            keyword: String::new(),
        };
        let cancel = ExportCancel::new();
        let mut visited = 0usize;
        let error = collect_export_request_rows(&ledger, &filters, now, &cancel, |_row| {
            visited += 1;
            if visited == 65 {
                cancel.cancel();
            }
            Ok(())
        })
        .expect_err("midway cancellation must stop the export");
        assert_eq!(error, ExportError::Cancelled);
        assert_eq!(visited, 65);
        assert_eq!(cancel.processed(), 60);
    }
}
