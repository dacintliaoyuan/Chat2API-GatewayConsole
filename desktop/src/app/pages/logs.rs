//! The run-log page (#172): live tail, gateway history and the read-only UM
//! login-round table.
//!
//! The live layer tails this instance's own service log; the history layer reads
//! the gateway's bounded `/admin/um/logs` face; the login-round layer reads
//! `/admin/um/login-rounds`. The page shows runtime events only and never mixes in
//! the per-request ledger rows.

use std::sync::Arc;
use std::time::Duration;

use chrono::Local;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    h_flex, v_flex, v_virtual_list, ActiveTheme as _, VirtualListScrollHandle,
};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, point, px, size, AnyElement, ClickEvent, Context, Entity, IntoElement, ParentElement,
    Render, ScrollDelta, ScrollEvent, ScrollStrategy, Styled, Subscription, Window,
};

use crate::app::components::{log_list, page_header::PageHeader};
use crate::app::services::Services;
use crate::config::LogLevels;
use crate::log_history::{
    append_history_rows, filter_history_rows, history_failure, parse_history_payload,
    HistoryClient, HistoryQuery, HistoryRange, HistoryRow, HistoryView, HttpHistoryClient,
    HISTORY_LIMIT,
};
use crate::login_rounds::{
    self, HttpLoginRounds, LoginRoundRow, LoginRoundsApi, LoginRoundsQuery, LoginRoundsView,
};
use crate::logstream::{self, plan_log_page, LevelFilter, LogReadError, LogStream, StreamLine};
use crate::overview::Tone;

/// The five history windows in the segmented control.
const HISTORY_RANGES: [HistoryRange; 5] = [
    HistoryRange::Today,
    HistoryRange::Day,
    HistoryRange::Week,
    HistoryRange::Month,
    HistoryRange::All,
];

/// The four independently toggled history levels.
const HISTORY_LEVELS: [(&str, &str); 4] = [
    ("error", "错误"),
    ("warn", "警告"),
    ("info", "信息"),
    ("debug", "调试"),
];

/// The three sub-tabs of the run-log page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogsTab {
    #[default]
    Live,
    History,
    LoginRounds,
}

impl LogsTab {
    pub const ALL: [LogsTab; 3] = [LogsTab::Live, LogsTab::History, LogsTab::LoginRounds];

    pub fn label(self) -> &'static str {
        match self {
            LogsTab::Live => "实时流",
            LogsTab::History => "历史检索",
            LogsTab::LoginRounds => "UM 登录轮次",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            LogsTab::Live => "live",
            LogsTab::History => "history",
            LogsTab::LoginRounds => "rounds",
        }
    }

    pub fn index(self) -> usize {
        match self {
            LogsTab::Live => 0,
            LogsTab::History => 1,
            LogsTab::LoginRounds => 2,
        }
    }
}

/// The two read seams the page needs. `new` uses the production HTTP clients;
/// tests inject fakes through [`LogsPage::new_with_sources`].
#[derive(Clone)]
pub struct LogSources {
    pub history: Arc<dyn HistoryClient>,
    pub login_rounds: Arc<dyn LoginRoundsApi>,
}

impl LogSources {
    pub fn http() -> Self {
        Self {
            history: Arc::new(HttpHistoryClient::new()),
            login_rounds: Arc::new(HttpLoginRounds::new()),
        }
    }
}

struct LiveState {
    keyword: String,
    input: Option<Entity<InputState>>,
    selected: std::collections::HashSet<logstream::LineId>,
    hidden: std::collections::HashSet<logstream::LineId>,
    level: usize,
    source: Option<String>,
    feedback: Option<String>,
    stream: Option<LogStream>,
    rows: Vec<StreamLine>,
    follow: bool,
    new_count: i32,
    status: String,
    failure: Option<String>,
    scroll: VirtualListScrollHandle,
    scroll_y: f32,
    expanded: Option<logstream::LineId>,
}

const LEVELS: [(&str, &str); 6] = [
    ("", "全部级别"),
    ("error", "错误"),
    ("warn", "警告"),
    ("info", "信息"),
    ("debug", "调试"),
    ("raw", "原始"),
];
fn live_source(line: &StreamLine) -> String {
    serde_json::from_str::<serde_json::Value>(&line.detail)
        .ok()
        .and_then(|v| {
            v.get("source")
                .or_else(|| v.get("category"))
                .or_else(|| v.get("event"))
                .and_then(|s| s.as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "本机".into())
}
impl LiveState {
    fn matches(&self, line: &StreamLine) -> bool {
        let level = LEVELS[self.level].0;
        (level.is_empty()
            || line.entry.level.eq_ignore_ascii_case(level)
            || (level == "warn" && line.entry.level.eq_ignore_ascii_case("warning")))
            && self.source.as_ref().is_none_or(|s| live_source(line) == *s)
            && (self.keyword.is_empty()
                || line.detail.to_lowercase().contains(&self.keyword)
                || line.entry.text.to_lowercase().contains(&self.keyword))
    }
}

struct HistoryState {
    searched: std::collections::HashSet<String>,
    query: HistoryQuery,
    view: Option<HistoryView>,
    loading: bool,
    epoch: u64,
    retry_cursor: Option<String>,
}

struct RoundsState {
    target_key: Option<String>,
    query: LoginRoundsQuery,
    view: Option<LoginRoundsView>,
    loading: bool,
    epoch: u64,
}

pub struct LogsPage {
    // Page entities survive evidence navigation. Window-owned offsets do not.
    page_scroll: gpui_kit::ScrollHandle,
    history_scroll: gpui_kit::ScrollHandle,
    rounds_scroll: gpui_kit::ScrollHandle,
    export_status: Option<String>,
    exporting: Option<crate::usage::ExportCancel>,
    services: Arc<Services>,
    sources: LogSources,
    tab: LogsTab,
    live: LiveState,
    history: HistoryState,
    rounds: RoundsState,
    history_keyword_input: Option<Entity<InputState>>,
    rounds_round_input: Option<Entity<InputState>>,
    rounds_q_input: Option<Entity<InputState>>,
    history_source_open: bool,
    expanded_history: Option<String>,
    expanded_round: Option<String>,
    subscriptions: Vec<Subscription>,
    started: bool,
}

impl LogsPage {
    pub fn new(cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self::new_with_sources(cx, services, LogSources::http())
    }

    pub fn new_with_sources(
        _cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: LogSources,
    ) -> Self {
        let config = services.config_snapshot();
        Self {
            page_scroll: Default::default(),
            history_scroll: Default::default(),
            rounds_scroll: Default::default(),
            services,
            sources,
            tab: LogsTab::Live,
            export_status: None,
            exporting: None,
            live: LiveState {
                keyword: String::new(),
                input: None,
                selected: Default::default(),
                hidden: Default::default(),
                level: 0,
                source: None,
                feedback: None,
                stream: None,
                rows: Vec::new(),
                follow: true,
                new_count: 0,
                status: "尚未读取本机日志".to_string(),
                failure: None,
                scroll: VirtualListScrollHandle::new(),
                scroll_y: 0.0,
                expanded: None,
            },
            history: HistoryState {
                searched: Default::default(),
                query: HistoryQuery {
                    range: HistoryRange::from_log_range(config.settings.log_range),
                    levels: config.settings.log_level,
                    source: String::new(),
                    keyword: config.settings.log_keyword,
                    cursor: None,
                    limit: HISTORY_LIMIT,
                },
                view: None,
                loading: false,
                epoch: 0,
                retry_cursor: None,
            },
            rounds: RoundsState {
                target_key: None,
                query: LoginRoundsQuery::default(),
                view: None,
                loading: false,
                epoch: 0,
            },
            history_keyword_input: None,
            rounds_round_input: None,
            rounds_q_input: None,
            history_source_open: false,
            expanded_history: None,
            expanded_round: None,
            subscriptions: Vec::new(),
            started: false,
        }
    }

    /// Starts the page refresh loop. `ConsoleApp` calls this after building the
    /// page; tests drive [`Self::refresh_now`] instead of waiting for a timer.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        cx.spawn(async move |this, cx| loop {
            let seconds = match this.update(cx, |page, _| {
                let config = page.services.config_snapshot();
                crate::app::theme::auto_refresh_seconds(&config)
            }) {
                Ok(seconds) => seconds,
                Err(_) => break,
            };
            // `Off` still wakes up so a later settings change is picked up, but the
            // tick itself skips the read. Re-reading after the wait also skips a
            // refresh when the interval was turned off during the wait.
            let wait = if seconds == 0 { 5 } else { seconds };
            cx.background_executor()
                .timer(Duration::from_secs(wait))
                .await;
            let seconds = match this.update(cx, |page, _| {
                let config = page.services.config_snapshot();
                crate::app::theme::auto_refresh_seconds(&config)
            }) {
                Ok(seconds) => seconds,
                Err(_) => break,
            };
            if seconds == 0 {
                continue;
            }
            if this
                .update(cx, |page, cx| {
                    if page.services.is_paused() {
                        return;
                    }
                    page.refresh_now(cx);
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
    }

    /// One refresh tick: poll the live tail and load the active tab's first read
    /// when it has not produced a view yet. Hidden windows pause the whole page.
    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        if self.services.is_paused() {
            cx.notify();
            return;
        }
        self.poll_live();
        match self.tab {
            LogsTab::Live => {}
            LogsTab::History => {
                if self.history.view.is_none() && !self.history.loading {
                    self.load_history(None, false, cx);
                }
            }
            LogsTab::LoginRounds => {
                if self.rounds.view.is_none() && !self.rounds.loading {
                    self.load_rounds(cx);
                }
            }
        }
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    /// 清理后丢弃受影响的快照，并让进行中的旧读取失效。
    pub(crate) fn discard_records(
        &mut self,
        category: crate::retention::RetentionCategory,
        cx: &mut Context<Self>,
    ) {
        if category == crate::retention::RetentionCategory::RuntimeLogs {
            self.history.epoch = self.history.epoch.wrapping_add(1);
            self.history.view = None;
            self.history.loading = false;
            self.history.retry_cursor = None;
            self.history.query.cursor = None;
            self.history.searched.clear();
            self.live.stream = None;
            self.live.rows.clear();
            self.live.selected.clear();
            self.live.hidden.clear();
            self.live.expanded = None;
            self.live.new_count = 0;
            self.live.feedback = None;
        } else {
            self.rounds.epoch = self.rounds.epoch.wrapping_add(1);
            self.rounds.view = None;
            self.rounds.loading = false;
        }
        self.refresh_now(cx);
    }

    pub fn tab(&self) -> LogsTab {
        self.tab
    }

    pub(crate) fn locate(&mut self, target: crate::app::evidence::Target, cx: &mut Context<Self>) {
        use crate::app::evidence::Target;
        match target {
            Target::History(id) => {
                self.history.query.keyword = id;
                self.history.query.range = HistoryRange::All;
                self.history.query.levels = LogLevels::from_flags(true, true, true, true);
                self.set_tab(LogsTab::History, cx);
            }
            Target::Login { round, key } => {
                self.rounds.target_key = key;
                self.rounds.query = LoginRoundsQuery {
                    round: round.to_string(),
                    q: String::new(),
                };
                self.set_tab(LogsTab::LoginRounds, cx);
            }
            _ => {}
        }
    }

    pub fn set_tab(&mut self, tab: LogsTab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        match tab {
            LogsTab::Live => self.poll_live(),
            LogsTab::History => {
                if self.history.view.is_none() && !self.history.loading {
                    self.load_history(None, false, cx);
                }
            }
            LogsTab::LoginRounds => {
                if self.rounds.view.is_none() && !self.rounds.loading {
                    self.load_rounds(cx);
                }
            }
        }
        cx.notify();
    }

    pub fn follow(&self) -> bool {
        self.live.follow
    }

    pub fn new_count(&self) -> i32 {
        self.live.new_count
    }

    pub fn live_rows(&self) -> &[StreamLine] {
        &self.live.rows
    }

    pub fn live_status(&self) -> &str {
        &self.live.status
    }

    pub fn live_failure(&self) -> Option<&str> {
        self.live.failure.as_deref()
    }

    pub fn expanded_live_row(&self) -> Option<logstream::LineId> {
        self.live.expanded
    }

    pub fn toggle_live_row(&mut self, id: logstream::LineId, cx: &mut Context<Self>) {
        self.live.expanded = if self.live.expanded == Some(id) {
            None
        } else {
            Some(id)
        };
        cx.notify();
    }

    pub fn follow_latest(&mut self, cx: &mut Context<Self>) {
        self.live.follow = true;
        self.live.new_count = 0;
        self.live.scroll.scroll_to_item(
            self.live
                .rows
                .iter()
                .filter(|r| self.live.matches(r))
                .count()
                .saturating_sub(1),
            ScrollStrategy::Top,
        );
        cx.notify();
    }

    /// Pauses tail following. The scroll handler calls this when the reader
    /// scrolls up; tests use the same seam because a headless window cannot
    /// inject a wheel event into a virtual list.
    pub fn pause_follow(&mut self, cx: &mut Context<Self>) {
        self.live.follow = false;
        cx.notify();
    }

    pub fn history_view(&self) -> Option<&HistoryView> {
        self.history.view.as_ref()
    }

    pub fn history_rows(&self) -> Vec<HistoryRow> {
        self.history
            .view
            .as_ref()
            .map(|view| filter_history_rows(&view.rows, &self.history.query.keyword))
            .unwrap_or_default()
    }

    pub fn history_loading(&self) -> bool {
        self.history.loading
    }

    pub fn history_keyword(&self) -> &str {
        &self.history.query.keyword
    }

    pub fn set_history_keyword(&mut self, keyword: String, cx: &mut Context<Self>) {
        self.history.query.keyword = keyword;
        self.continue_search(cx);
        cx.notify();
    }

    fn continue_search(&mut self, cx: &mut Context<Self>) {
        if self.history.loading
            || self.history.query.keyword.trim().is_empty()
            || self.tab != LogsTab::History
        {
            return;
        }
        let Some(view) = self.history.view.as_mut() else {
            return;
        };
        if view.tone == Tone::Bad
            || filter_history_rows(&view.rows, &self.history.query.keyword).len()
                >= HISTORY_LIMIT as usize
        {
            return;
        }
        let Some(cursor) = view.earlier.clone() else {
            return;
        };
        if !self.history.searched.insert(cursor.clone()) {
            view.tone = Tone::Bad;
            view.status = "检索未完成，历史游标重复".into();
            return;
        }
        self.load_history(Some(cursor), true, cx);
    }

    pub(crate) fn apply_import(&mut self, cx: &mut Context<Self>) {
        let settings = self.services.config_snapshot().settings;
        self.history.query.range = HistoryRange::from_log_range(settings.log_range);
        self.history.query.levels = settings.log_level;
        // Invalidate a pending read even when the new query cannot run yet.
        self.history.epoch = self.history.epoch.wrapping_add(1);
        self.history.loading = false;
        self.history.retry_cursor = None;
        self.history.query.cursor = None;
        self.history.searched.clear();
        self.history.view = None;
        if self.tab == LogsTab::History {
            self.load_history(None, false, cx);
        }
        cx.notify();
    }

    pub fn set_history_range(&mut self, range: HistoryRange, cx: &mut Context<Self>) {
        if self.history.query.range == range {
            return;
        }
        self.history.query.range = range;
        self.load_history(None, false, cx);
    }

    pub fn set_history_source(&mut self, source: String, cx: &mut Context<Self>) {
        if self.history.query.source == source {
            return;
        }
        self.history.query.source = source;
        self.load_history(None, false, cx);
    }

    pub fn toggle_history_level(&mut self, level: &str, cx: &mut Context<Self>) {
        self.history.query.levels = self.history.query.levels.toggle(level);
        self.load_history(None, false, cx);
    }

    pub fn load_earlier_history(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self
            .history
            .view
            .as_ref()
            .and_then(|view| view.earlier.clone())
        else {
            return;
        };
        self.load_history(Some(cursor), true, cx);
    }

    pub fn refresh_history(&mut self, cx: &mut Context<Self>) {
        self.load_history(None, false, cx);
    }

    pub fn retry_history(&mut self, cx: &mut Context<Self>) {
        let cursor = self.history.retry_cursor.clone();
        self.load_history(cursor.clone(), cursor.is_some(), cx);
    }

    pub fn rounds_view(&self) -> Option<&LoginRoundsView> {
        self.rounds.view.as_ref()
    }

    pub fn rounds_rows(&self) -> &[LoginRoundRow] {
        self.rounds
            .view
            .as_ref()
            .map(|view| view.rows())
            .unwrap_or(&[])
    }

    pub fn rounds_loading(&self) -> bool {
        self.rounds.loading
    }

    pub fn set_rounds_query(&mut self, query: LoginRoundsQuery, cx: &mut Context<Self>) {
        if self.rounds.query == query {
            return;
        }
        self.rounds.target_key = None;
        self.expanded_round = None;
        self.rounds.view = None;
        self.rounds.query = query;
        self.load_rounds(cx);
    }

    pub fn retry_rounds(&mut self, cx: &mut Context<Self>) {
        self.load_rounds(cx);
    }

    fn poll_live(&mut self) {
        let scroll_y = self.live.scroll.offset().y.as_f32();
        if self.live.follow && scroll_y > self.live.scroll_y + 0.5 {
            self.live.follow = false;
        }
        self.live.scroll_y = scroll_y;
        if self.live.stream.is_none() {
            match LogStream::open(&self.services.paths.service_log) {
                Ok(stream) => {
                    self.live.rows = stream.lines().iter().cloned().collect();
                    self.live.stream = Some(stream);
                    self.live.failure = None;
                    self.live.follow = true;
                    self.live.new_count = 0;
                    self.live.status = self.live_status_text();
                    self.live.scroll.scroll_to_item(
                        self.live
                            .rows
                            .iter()
                            .filter(|r| self.live.matches(r))
                            .count()
                            .saturating_sub(1),
                        ScrollStrategy::Top,
                    );
                }
                Err(LogReadError::Missing) => {
                    self.live.status = "本机实例日志尚未产生".to_string();
                    self.live.failure = None;
                }
                Err(LogReadError::Failed(reason)) => {
                    self.live.failure = Some(reason.clone());
                    self.live.status = format!("实时流读取失败：{reason}");
                }
            }
            return;
        }

        let scroll_y = self.live.scroll.offset().y.as_f32();
        self.live.scroll_y = scroll_y;
        let (outcome, entries) = {
            let stream = self.live.stream.as_mut().expect("the live stream is open");
            match stream.poll() {
                Ok(outcome) => {
                    let entries: Vec<StreamLine> = stream.lines().iter().cloned().collect();
                    (Some(outcome), entries)
                }
                Err(LogReadError::Missing) => {
                    self.live.stream = None;
                    self.live.rows.clear();
                    self.live.failure = None;
                    self.live.new_count = 0;
                    self.live.status = "本机实例日志尚未产生".to_string();
                    return;
                }
                Err(LogReadError::Failed(reason)) => {
                    self.live.failure = Some(reason.clone());
                    self.live.status = format!("实时流读取失败：{reason}");
                    return;
                }
            }
        };
        let Some(outcome) = outcome else {
            return;
        };
        if outcome.reset {
            self.live.hidden.clear();
            self.live.selected.clear();
        }
        let current: std::collections::HashSet<_> = entries.iter().map(|line| line.id).collect();
        self.live.hidden.retain(|id| current.contains(id));
        let entries: Vec<_> = entries
            .into_iter()
            .filter(|e| !self.live.hidden.contains(&e.id))
            .collect();
        self.live.selected.retain(|id| current.contains(id));
        let plan = plan_log_page(
            &self.live.rows,
            &entries,
            &outcome.appended,
            outcome.reset,
            outcome.trimmed,
            false,
            self.live.follow,
            scroll_y,
            self.live.new_count,
            LevelFilter::All,
            "",
        );
        self.live.rows = plan.rows;
        self.live.new_count = plan.new_count;
        if plan.rebuild {
            self.live.expanded = None;
        }
        if let Some(y) = plan.scroll_y {
            self.live.scroll.set_offset(point(px(0.), px(y)));
            self.live.scroll_y = y;
        }
        if self.live.follow {
            self.live.scroll.scroll_to_item(
                self.live
                    .rows
                    .iter()
                    .filter(|r| self.live.matches(r))
                    .count()
                    .saturating_sub(1),
                ScrollStrategy::Top,
            );
        }
        self.live.failure = None;
        self.live.status = self.live_status_text();
    }

    fn live_status_text(&self) -> String {
        if self.live.rows.is_empty() {
            "本机实例日志暂无内容".to_string()
        } else if self.live.follow {
            format!("实时流 · {} 条 · 跟随中", self.live.rows.len())
        } else {
            format!("实时流 · {} 条 · 已暂停跟随", self.live.rows.len())
        }
    }

    fn on_live_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab != LogsTab::Live {
            return;
        }
        let delta = event.delta;
        let upward = match delta {
            ScrollDelta::Pixels(delta) => delta.y > px(0.),
            ScrollDelta::Lines(delta) => delta.y > 0.,
        };
        if upward {
            self.live.follow = false;
        } else {
            let at_bottom = self.live.scroll.offset().y <= self.live.scroll.max_offset().y + px(2.);
            if at_bottom {
                self.live.follow = true;
                self.live.new_count = 0;
            }
        }
        self.live.scroll_y = self.live.scroll.offset().y.as_f32();
        cx.notify();
    }

    fn load_history(&mut self, cursor: Option<String>, append: bool, cx: &mut Context<Self>) {
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.history.view = Some(history_failure(reason, self.history.view.as_ref()));
                self.history.retry_cursor = cursor;
                cx.notify();
                return;
            }
        };
        self.history.epoch = self.history.epoch.wrapping_add(1);
        let epoch = self.history.epoch;
        if !append {
            self.history.searched.clear();
        }
        self.history.query.cursor = cursor.clone();
        self.history.loading = true;
        cx.notify();

        let client = Arc::clone(&self.sources.history);
        let base = self.services.base_url();
        let query = self.history.query.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move { client.read_history(&base, &token, &query) })
                .await;
            this.update(cx, |page, cx| {
                page.finish_history(epoch, append, cursor, outcome, cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish_history(
        &mut self,
        epoch: u64,
        append: bool,
        cursor: Option<String>,
        outcome: Result<serde_json::Value, String>,
        cx: &mut Context<Self>,
    ) {
        if epoch != self.history.epoch {
            return;
        }
        self.history.loading = false;
        let previous = self.history.view.clone();
        let view = match outcome {
            Ok(payload) => match parse_history_payload(&payload) {
                Ok(page) if page.tone == Tone::Bad => {
                    self.history.retry_cursor = cursor;
                    let mut failed = history_failure(page.status, previous.as_ref());
                    failed.sources = page.sources;
                    failed
                }
                Ok(page) if append => {
                    self.history.retry_cursor = None;
                    merge_history(previous.as_ref(), page)
                }
                Ok(page) => {
                    self.history.retry_cursor = None;
                    page
                }
                Err(reason) => {
                    self.history.retry_cursor = cursor;
                    history_failure(reason, previous.as_ref())
                }
            },
            Err(reason) => {
                self.history.retry_cursor = cursor;
                history_failure(reason, previous.as_ref())
            }
        };
        self.history.view = Some(view);
        self.continue_search(cx);
        cx.notify();
    }

    fn load_rounds(&mut self, cx: &mut Context<Self>) {
        self.rounds.epoch = self.rounds.epoch.wrapping_add(1);
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.rounds.loading = false;
                self.rounds.view = Some(LoginRoundsView::failed(reason));
                cx.notify();
                return;
            }
        };
        let api = Arc::clone(&self.sources.login_rounds);
        let base = self.services.base_url();
        let query = self.rounds.query.clone();
        let epoch = self.rounds.epoch;
        self.rounds.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let view = cx
                .background_spawn(async move { login_rounds::read(&*api, &base, &token, &query) })
                .await;
            this.update(cx, |page, cx| page.finish_rounds(epoch, view, cx))
                .ok();
        })
        .detach();
    }

    fn finish_rounds(&mut self, epoch: u64, mut view: LoginRoundsView, cx: &mut Context<Self>) {
        if epoch != self.rounds.epoch {
            return;
        }
        self.rounds.loading = false;
        if let (Some(key), LoginRoundsView::Loaded(page)) = (&self.rounds.target_key, &mut view) {
            // 同一轮号可能属于另一轮网关进程。只展示原始证据，清理后不得替换。
            page.rows.retain(|row| &row.key == key);
            page.scope.clear();
            page.table_visible = !page.rows.is_empty();
            if page.table_visible {
                self.expanded_round = Some(key.clone());
                page.status = "已定位对应的 UM 登录轮次".into();
            } else {
                self.expanded_round = None;
                page.status = "未找到对应的 UM 登录轮次".into();
                page.tone = Tone::Warn;
                page.empty_text = if page.truncated {
                    "本页未找到目标记录，查询结果已达上限。"
                } else {
                    "原记录可能已清理。更改筛选可查看其他轮次。"
                }
                .into();
            }
        }
        self.rounds.view = Some(view);
        cx.notify();
    }

    fn sync_rounds_query(&mut self, cx: &mut Context<Self>) {
        let round = self
            .rounds_round_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let q = self
            .rounds_q_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        self.set_rounds_query(LoginRoundsQuery { round, q }, cx);
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选实时日志"));
            let subscription =
                cx.subscribe_in(&input, window, |page, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        page.live.keyword = input.read(cx).value().trim().to_lowercase();
                        page.filter_changed(cx);
                    }
                });
            self.live.input = Some(input);
            self.subscriptions.push(subscription);
        }
        if self.history_keyword_input.is_none() {
            let keyword = self.history.query.keyword.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索所选时段的日志")
                    .default_value(keyword)
            });
            let subscription = cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let keyword = this
                            .history_keyword_input
                            .as_ref()
                            .map(|input| input.read(cx).value().to_string())
                            .unwrap_or_default();
                        this.set_history_keyword(keyword, cx);
                    }
                },
            );
            self.history_keyword_input = Some(input);
            self.subscriptions.push(subscription);
        }
        if self.rounds_round_input.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("轮次（数字）")
                    .default_value(self.rounds.query.round.clone())
            });
            let subscription = cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.sync_rounds_query(cx);
                    }
                },
            );
            self.rounds_round_input = Some(input);
            self.subscriptions.push(subscription);
        }
        if self.rounds_q_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("原因 / 结果 / 触发来源"));
            let subscription = cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.sync_rounds_query(cx);
                    }
                },
            );
            self.rounds_q_input = Some(input);
            self.subscriptions.push(subscription);
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("logs-tabs")
            .test_support()
            .aria_label("运行日志子标签")
            .flex_wrap()
            .gap_1()
            .children(LogsTab::ALL.map(|tab| {
                let selected = self.tab == tab;
                let button = Button::new(format!("logs-tab-{}", tab.key()))
                    .label(tab.label())
                    .compact()
                    .accessibility_label(format!("{}子标签", tab.label()))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)));
                let button = if selected {
                    button.primary()
                } else {
                    button.ghost()
                };
                control(
                    format!("logs-tab-{}", tab.key()),
                    format!("{}子标签", tab.label()),
                    button,
                )
            }))
    }

    fn filter_changed(&mut self, cx: &mut Context<Self>) {
        self.live.selected.clear();
        self.live.feedback = None;
        self.live.expanded = None;
        self.live.new_count = 0;
        if self.live.follow {
            self.follow_latest(cx);
        }
        cx.notify();
    }

    fn live_controls(&self, count: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self
            .live
            .source
            .clone()
            .unwrap_or_else(|| "全部来源".into());
        h_flex()
            .gap_1()
            .flex_wrap()
            .when_some(self.live.input.clone(), |bar, input| {
                bar.child(
                    Input::new(&input)
                        .id("logs-live-keyword")
                        .w(px(154.))
                        .cleanable(true),
                )
            })
            .child(
                Button::new("logs-live-level")
                    .compact()
                    .label(LEVELS[self.live.level].1)
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.live.level = (page.live.level + 1) % LEVELS.len();
                        page.filter_changed(cx);
                    })),
            )
            .child(
                Button::new("logs-live-source")
                    .compact()
                    .label(label)
                    .on_click(cx.listener(|page, _, _, cx| {
                        let sources: std::collections::BTreeSet<_> =
                            page.live.rows.iter().map(live_source).collect();
                        page.live.source = sources
                            .into_iter()
                            .find(|s| page.live.source.as_ref().is_none_or(|prev| s > prev));
                        page.filter_changed(cx);
                    })),
            )
            .child(
                Button::new("logs-pause")
                    .compact()
                    .label(if self.live.follow {
                        "暂停跟随"
                    } else {
                        "恢复跟随"
                    })
                    .on_click(cx.listener(|page, _, _, cx| {
                        if page.live.follow {
                            page.pause_follow(cx);
                        } else {
                            page.follow_latest(cx);
                        }
                        page.live.status = page.live_status_text();
                    })),
            )
            .child(
                Button::new("logs-live-copy")
                    .compact()
                    .label(format!("复制所选 ({})", self.live.selected.len()))
                    .on_click(cx.listener(|page, _, _, cx| {
                        let lines: Vec<_> = page
                            .live
                            .rows
                            .iter()
                            .filter(|r| page.live.selected.contains(&r.id) && page.live.matches(r))
                            .map(|r| crate::logs::diagnostic_text(&r.detail))
                            .collect();
                        page.live.feedback = Some(if lines.is_empty() {
                            "请先选择日志".into()
                        } else {
                            match crate::clipboard::write_in_app(&lines.join("\n"), cx) {
                                Ok(()) => format!("已复制 {} 条", lines.len()),
                                Err(e) => format!("复制失败：{e}"),
                            }
                        });
                        cx.notify();
                    })),
            )
            .child(
                Button::new("logs-clear")
                    .compact()
                    .label("清空显示")
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.live
                            .hidden
                            .extend(page.live.rows.drain(..).map(|r| r.id));
                        page.live.selected.clear();
                        page.live.expanded = None;
                        page.live.new_count = 0;
                        page.live.feedback = None;
                        page.live.status = page.live_status_text();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("logs-match-count")
                    .test_support()
                    .aria_label(count.to_string())
                    .text_xs()
                    .child(format!("匹配 {count} 条")),
            )
            .when_some(self.live.feedback.clone(), |bar, text| {
                bar.child(div().text_xs().child(text))
            })
    }

    fn export_logs(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.exporting {
            job.cancel();
            cx.notify();
            return;
        }
        let mut query = self.history.query.clone();
        query.cursor = None;
        let live = self.tab == LogsTab::Live;
        let mut lines: Vec<_> = if live {
            self.live
                .rows
                .iter()
                .filter(|line| self.live.matches(line))
                .map(|line| crate::logs::diagnostic_text(&line.detail))
                .collect()
        } else {
            Vec::new()
        };
        let path = crate::config::usage_export_path(
            &self.services.config_snapshot(),
            &self.services.paths.instance_dir,
        )
        .with_file_name("logs.txt");
        let client = self.sources.history.clone();
        let token = self.services.control_token();
        let base = self.services.base_url();
        let cancel = crate::usage::ExportCancel::new();
        self.exporting = Some(cancel.clone());
        self.export_status = Some("正在导出…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: Result<String, String> = cx
                .background_spawn(async move {
                    if !live {
                        let token = token?;
                        let mut cursors = std::collections::HashSet::new();
                        let mut seen = std::collections::HashSet::new();
                        loop {
                            if cancel.is_cancelled() {
                                return Err(crate::usage::ExportError::Cancelled.to_string());
                            }
                            let page = parse_history_payload(
                                &client.read_history(&base, &token, &query)?,
                            )?;
                            if page.tone == Tone::Bad
                                || (!page.note.is_empty() && page.tone == Tone::Warn)
                            {
                                return Err("读取未完成，未导出部分记录".into());
                            }
                            for row in filter_history_rows(&page.rows, &query.keyword) {
                                if seen.insert(row.key) {
                                    lines.push(format!(
                                        "{} {} {} {}",
                                        row.at.map(|v| v.to_string()).unwrap_or_default(),
                                        crate::logs::diagnostic_text(&row.level),
                                        crate::logs::diagnostic_text(&row.source),
                                        crate::logs::diagnostic_text(&row.text)
                                    ));
                                }
                            }
                            let Some(next) = page.earlier else { break };
                            if !cursors.insert(next.clone()) {
                                return Err("历史游标重复，已停止导出".into());
                            }
                            query.cursor = Some(next);
                        }
                    }
                    if lines.is_empty() {
                        return Err("没有可导出的日志".into());
                    }
                    let file = crate::usage::write_export_with_cancel(
                        &path,
                        lines.join("\n").as_bytes(),
                        &cancel,
                    )
                    .map_err(|err| err.to_string())?;
                    Ok(format!("已导出 {} 条至 {}", lines.len(), file.display()))
                })
                .await;
            this.update(cx, |page, cx| {
                page.exporting = None;
                page.export_status =
                    Some(result.unwrap_or_else(|e| crate::logs::diagnostic_text(&e)));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_live(&mut self, stacked: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let tone = if self.live.failure.is_some() {
            Tone::Bad
        } else if self.live.rows.is_empty() {
            Tone::Warn
        } else {
            Tone::Good
        };
        let status_color = crate::app::theme::tone_color(tone, &theme);
        let rows: Vec<_> = self
            .live
            .rows
            .iter()
            .filter(|r| self.live.matches(r))
            .cloned()
            .collect();
        let count = rows.len();
        let layout = log_list::RowLayout::new(stacked, cx);
        let sizes = rows
            .iter()
            .map(|line| {
                let expanded = self.live.expanded == Some(line.id);
                size(px(0.), px(layout.height(expanded)))
            })
            .collect::<Vec<_>>();
        let entity = cx.entity();
        let now = Local::now();
        let mono = theme.mono_font_family.clone();
        let list = v_virtual_list(
            entity,
            "logs-live-list",
            std::rc::Rc::new(sizes),
            move |page, range, _window, cx| {
                let mut elements = Vec::new();
                for index in range {
                    let Some(line) = rows.get(index).cloned() else {
                        continue;
                    };
                    let expanded = page.live.expanded == Some(line.id);
                    let click = cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        this.toggle_live_row(line.id, cx);
                    });
                    let id = line.id;
                    let selected = page.live.selected.contains(&id);
                    let item = log_list::render_live_row(
                        layout,
                        &line,
                        now,
                        expanded,
                        mono.clone(),
                        &theme,
                        click,
                    );
                    elements.push(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_1()
                            .when(!page.live.keyword.is_empty(), |e| {
                                e.bg(theme.warning.opacity(0.12))
                            })
                            .child(
                                Checkbox::new(format!("logs-select-{}", id.offset))
                                    .checked(selected)
                                    .accessibility_label("选择日志")
                                    .when(!stacked, |checkbox| checkbox.label("选择"))
                                    .on_click(cx.listener(move |page, v: &bool, _, cx| {
                                        if *v {
                                            page.live.selected.insert(id);
                                        } else {
                                            page.live.selected.remove(&id);
                                        }
                                        page.live.feedback = None;
                                        cx.notify();
                                    })),
                            )
                            .when_some(request_id(&line.detail), |r, id| {
                                r.child(request_link(id, stacked, cx))
                            })
                            .child(div().flex_1().min_w_0().child(item))
                            .into_any_element(),
                    );
                }
                elements
            },
        )
        .flex_1()
        .min_h_0()
        .track_scroll(&self.live.scroll);

        v_flex()
            .id("page-logs-live")
            .test_support()
            .aria_label("实时流")
            .w_full()
            .when(!stacked, |d| d.h_full())
            .min_h_0()
            .gap_2()
            .child(self.live_controls(count, cx))
            .child(
                h_flex()
                    .id("logs-live-status")
                    .test_support()
                    .aria_label("实时流状态")
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(status_color)
                            .child(self.live.status.clone()),
                    )
                    .when(self.live.failure.is_some(), |this| {
                        this.child(control(
                            "logs-live-retry".to_string(),
                            "重试读取本机日志".to_string(),
                            Button::new("logs-live-retry")
                                .label("重试")
                                .compact()
                                .accessibility_label("重试读取本机日志")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.live.stream = None;
                                    this.refresh_now(cx);
                                })),
                        ))
                    }),
            )
            .child(
                div()
                    .id("logs-live-scroll")
                    .test_support()
                    .aria_label("实时日志列表")
                    .on_scroll(cx.listener(Self::on_live_scroll))
                    .relative()
                    .when(!stacked, |d| d.flex_1())
                    .when(stacked, |d| d.h(px(248.)).flex_shrink_0())
                    .min_h_0()
                    .w_full()
                    .child(list)
                    .when(!self.live.follow && self.live.new_count > 0, |this| {
                        this.child(
                            div()
                                .id("logs-live-follow")
                                .test_support()
                                .aria_label("有新日志")
                                .absolute()
                                .bottom_4()
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(control(
                                    "logs-live-follow".to_string(),
                                    "有新日志".to_string(),
                                    Button::new("logs-live-follow-button")
                                        .label(format!("有新日志（{}）", self.live.new_count))
                                        .primary()
                                        .accessibility_label("有新日志")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.follow_latest(cx);
                                        })),
                                )),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_history(&mut self, stacked: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = self.history.view.clone();
        let rows = self.history_rows();
        let status = if self.history.loading && self.history.view.is_none() {
            "正在读取历史日志…".to_string()
        } else {
            view.as_ref()
                .map(|view| view.status.clone())
                .unwrap_or_else(|| "尚未读取历史日志".to_string())
        };
        let tone = view.as_ref().map(|view| view.tone).unwrap_or(Tone::Neutral);
        let status_color = crate::app::theme::tone_color(tone, &theme);
        let note = view
            .as_ref()
            .map(|view| view.note.clone())
            .unwrap_or_default();
        let empty = view.as_ref().map(|view| view.empty).unwrap_or(false);
        let view_has_rows = view
            .as_ref()
            .map(|view| !view.rows.is_empty())
            .unwrap_or(false);
        let failed = view
            .as_ref()
            .map(|view| view.tone == Tone::Bad)
            .unwrap_or(false);
        let levels = self.history.query.levels;
        let range = self.history.query.range;
        let source = self.history.query.source.clone();
        let sources = view
            .as_ref()
            .map(|view| view.sources.clone())
            .unwrap_or_default();
        let earlier = view.as_ref().and_then(|view| view.earlier.clone());
        let keyword_input = self.history_keyword_input.clone();
        let now = Local::now();
        let mono = theme.mono_font_family.clone();
        let expanded = self.expanded_history.clone();

        let mut row_elements = Vec::new();
        for row in &rows {
            let key = row.key.clone();
            let expanded_row = expanded.as_deref() == Some(row.key.as_str());
            let click = cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.toggle_history_row(key.clone(), cx);
            });
            if let Some(id) = request_id(&row.detail).or_else(|| request_id(&row.text)) {
                row_elements.push(request_link(id, false, cx));
            }
            row_elements.push(log_list::render_history_row(
                log_list::RowLayout::new(stacked, cx),
                row,
                now,
                expanded_row,
                mono.clone(),
                &theme,
                click,
            ));
        }

        v_flex()
            .id("page-logs-history")
            .test_support()
            .aria_label("历史检索")
            .w_full()
            .when(!stacked, |d| d.h_full())
            .min_h_0()
            .gap_2()
            .child(self.render_history_filters(range, levels, &sources, &source, keyword_input, cx))
            .child(
                h_flex()
                    .id("logs-history-status")
                    .test_support()
                    .aria_label("历史日志状态")
                    .gap_2()
                    .child(div().text_sm().text_color(status_color).child(status))
                    .when(!note.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                    })
                    .when(failed && !self.history.loading, |this| {
                        this.child(control(
                            "logs-history-retry".to_string(),
                            "重试读取历史日志".to_string(),
                            Button::new("logs-history-retry")
                                .label("重试")
                                .compact()
                                .accessibility_label("重试读取历史日志")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.retry_history(cx);
                                })),
                        ))
                    })
                    .when(earlier.is_some() && !self.history.loading, |this| {
                        this.child(control(
                            "logs-history-earlier".to_string(),
                            "加载更早的历史日志".to_string(),
                            Button::new("logs-history-earlier")
                                .label("加载更早")
                                .compact()
                                .accessibility_label("加载更早的历史日志")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.load_earlier_history(cx);
                                })),
                        ))
                    }),
            )
            .child(
                div()
                    .id("logs-history-scroll")
                    .test_support()
                    .aria_label("历史日志列表")
                    .when(!stacked, |d| d.flex_1())
                    .when(stacked, |d| d.h(px(248.)).flex_shrink_0())
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.history_scroll)
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .gap_1()
                            .when(empty && !self.history.loading, |this| {
                                this.child(
                                    div()
                                        .id("logs-history-empty")
                                        .test_support()
                                        .aria_label("历史日志空态")
                                        .py_12()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("读取范围内没有符合条件的日志"),
                                )
                            })
                            .when(
                                view_has_rows && rows.is_empty() && !self.history.loading,
                                |this| {
                                    this.child(
                                        div()
                                            .id("logs-history-filtered-empty")
                                            .test_support()
                                            .aria_label("关键词无匹配")
                                            .py_12()
                                            .text_sm()
                                            .text_color(theme.muted_foreground)
                                            .child("没有匹配关键词的行"),
                                    )
                                },
                            )
                            .children(row_elements),
                    ),
            )
            .into_any_element()
    }

    fn render_history_filters(
        &self,
        range: HistoryRange,
        levels: LogLevels,
        sources: &[String],
        source: &str,
        keyword_input: Option<Entity<InputState>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let source_label = if source.is_empty() {
            "全部".to_string()
        } else {
            source.to_string()
        };
        let source_options = std::iter::once(("全部".to_string(), String::new()))
            .chain(
                sources
                    .iter()
                    .map(|source| (source.clone(), source.clone())),
            )
            .collect::<Vec<_>>();
        let mut option_elements = Vec::new();
        for (index, (label, value)) in source_options.into_iter().enumerate() {
            let selected = value == source;
            let id = if value.is_empty() {
                "logs-history-source-all".to_string()
            } else {
                format!("logs-history-source-{index}")
            };
            let button = Button::new(id)
                .label(label)
                .compact()
                .accessibility_label("选择日志来源")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.history_source_open = false;
                    this.set_history_source(value.clone(), cx);
                }));
            option_elements.push(if selected {
                button.primary()
            } else {
                button.ghost()
            });
        }
        let option_elements: Vec<_> = option_elements
            .into_iter()
            .enumerate()
            .map(|(index, button)| {
                control(
                    format!("logs-history-source-option-{index}"),
                    "选择日志来源".to_string(),
                    button,
                )
            })
            .collect();

        v_flex()
            .id("logs-history-filters")
            .test_support()
            .aria_label("历史检索筛选")
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .children(HISTORY_RANGES.map(|item| {
                        let selected = range == item;
                        let button = Button::new(format!("logs-history-range-{}", item.key()))
                            .label(item.label())
                            .compact()
                            .accessibility_label(format!("时间范围 {}", item.label()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_history_range(item, cx);
                            }));
                        let button = if selected {
                            button.primary()
                        } else {
                            button.ghost()
                        };
                        control(
                            format!("logs-history-range-{}", item.key()),
                            format!("时间范围 {}", item.label()),
                            button,
                        )
                    })),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .children(HISTORY_LEVELS.map(|(key, label)| {
                        control(
                            format!("logs-history-level-{key}"),
                            format!("{label}级别"),
                            Checkbox::new(format!("logs-history-level-{key}"))
                                .label(label)
                                .checked(levels.matches(key))
                                .accessibility_label(format!("{label}级别"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_history_level(key, cx);
                                })),
                        )
                    })),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .child(control(
                        "logs-history-source".to_string(),
                        "来源筛选".to_string(),
                        Button::new("logs-history-source")
                            .label(format!("来源：{source_label}"))
                            .compact()
                            .accessibility_label("来源筛选")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.history_source_open = !this.history_source_open;
                                cx.notify();
                            })),
                    ))
                    .when(self.history_source_open, |this| {
                        this.child(
                            h_flex()
                                .id("logs-history-source-menu")
                                .test_support()
                                .aria_label("日志来源选项")
                                .flex_wrap()
                                .gap_1()
                                .p_1()
                                .rounded_md()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.popover)
                                .children(option_elements),
                        )
                    })
                    .when_some(keyword_input, |this, input| {
                        this.child(control(
                            "logs-history-keyword".to_string(),
                            "搜索历史日志".to_string(),
                            Input::new(&input)
                                .id("logs-history-keyword")
                                .aria_label("搜索历史日志")
                                .w(px(240.))
                                .cleanable(true),
                        ))
                    })
                    .child(control(
                        "logs-history-refresh".to_string(),
                        "刷新历史日志".to_string(),
                        Button::new("logs-history-refresh")
                            .label("刷新")
                            .compact()
                            .accessibility_label("刷新历史日志")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh_history(cx);
                            })),
                    )),
            )
            .into_any_element()
    }

    fn toggle_history_row(&mut self, key: String, cx: &mut Context<Self>) {
        self.expanded_history = if self.expanded_history.as_deref() == Some(key.as_str()) {
            None
        } else {
            Some(key)
        };
        cx.notify();
    }

    fn render_rounds(&mut self, stacked: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let view = self.rounds.view.clone();
        let (status, tone, scope, empty_text) = match &view {
            Some(LoginRoundsView::Loaded(page)) => (
                page.status.clone(),
                page.tone,
                page.scope.clone(),
                page.empty_text.clone(),
            ),
            Some(LoginRoundsView::Unavailable { reason }) => (
                format!("登录轮次不可用：{reason}"),
                Tone::Bad,
                String::new(),
                String::new(),
            ),
            Some(LoginRoundsView::Failed(reason)) => (
                format!("登录轮次读取失败：{reason}"),
                Tone::Bad,
                String::new(),
                String::new(),
            ),
            None => (
                "尚未读取登录轮次".to_string(),
                Tone::Neutral,
                String::new(),
                String::new(),
            ),
        };
        let status_color = crate::app::theme::tone_color(tone, &theme);
        let failed = matches!(
            &view,
            Some(LoginRoundsView::Unavailable { .. }) | Some(LoginRoundsView::Failed(_))
        );
        let rows = view
            .as_ref()
            .map(|view| view.rows().to_vec())
            .unwrap_or_default();
        let round_input = self.rounds_round_input.clone();
        let q_input = self.rounds_q_input.clone();
        let expanded = self.expanded_round.clone();
        let mono = theme.mono_font_family.clone();

        let mut row_elements = Vec::new();
        for row in &rows {
            let key = row.key.clone();
            let expanded_row = expanded.as_deref() == Some(row.key.as_str());
            let click = cx.listener(move |this, _: &ClickEvent, _window, cx| {
                this.toggle_round_row(key.clone(), cx);
            });
            row_elements.push(log_list::render_round_row(
                row,
                expanded_row,
                mono.clone(),
                &theme,
                click,
            ));
        }

        v_flex()
            .id("page-logs-rounds")
            .test_support()
            .aria_label("UM 登录轮次")
            .aria_description(format!("当前轮次筛选：{}", self.rounds.query.round))
            .w_full()
            .when(!stacked, |d| d.h_full())
            .min_h_0()
            .gap_2()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .items_center()
                    .when_some(round_input, |this, input| {
                        this.child(control(
                            "logs-rounds-number".to_string(),
                            "按轮次筛选".to_string(),
                            Input::new(&input)
                                .id("logs-rounds-number")
                                .aria_label("按轮次筛选")
                                .w(px(110.))
                                .cleanable(true),
                        ))
                    })
                    .when_some(q_input, |this, input| {
                        this.child(control(
                            "logs-rounds-q".to_string(),
                            "按原因或结果筛选登录轮次".to_string(),
                            Input::new(&input)
                                .id("logs-rounds-q")
                                .aria_label("按原因或结果筛选登录轮次")
                                .w(px(240.))
                                .cleanable(true),
                        ))
                    })
                    .child(control(
                        "logs-rounds-refresh".to_string(),
                        "刷新登录轮次".to_string(),
                        Button::new("logs-rounds-refresh")
                            .label("刷新")
                            .compact()
                            .accessibility_label("刷新登录轮次")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.retry_rounds(cx);
                            })),
                    ))
                    .when(failed && !self.rounds.loading, |this| {
                        this.child(control(
                            "logs-rounds-retry".to_string(),
                            "重试读取登录轮次".to_string(),
                            Button::new("logs-rounds-retry")
                                .label("重试")
                                .compact()
                                .accessibility_label("重试读取登录轮次")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.retry_rounds(cx);
                                })),
                        ))
                    }),
            )
            .child(
                h_flex()
                    .id("logs-rounds-status")
                    .test_support()
                    .aria_label("登录轮次状态")
                    .gap_2()
                    .child(div().text_sm().text_color(status_color).child(status))
                    .when(!scope.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(scope),
                        )
                    }),
            )
            .child(
                div()
                    .id("logs-rounds-scroll")
                    .test_support()
                    .aria_label("登录轮次列表")
                    .when(!stacked, |d| d.flex_1())
                    .when(stacked, |d| d.h(px(248.)).flex_shrink_0())
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.rounds_scroll)
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .gap_1()
                            .when(view.is_none() && !self.rounds.loading, |this| {
                                this.child(
                                    div()
                                        .id("logs-rounds-empty")
                                        .test_support()
                                        .aria_label("登录轮次空态")
                                        .py_12()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("尚未读取登录轮次"),
                                )
                            })
                            .when(!empty_text.is_empty(), |this| {
                                this.child(
                                    div()
                                        .id("logs-rounds-empty")
                                        .test_support()
                                        .aria_label("登录轮次空态")
                                        .py_12()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(empty_text.clone()),
                                )
                            })
                            .children(row_elements),
                    ),
            )
            .into_any_element()
    }

    fn toggle_round_row(&mut self, key: String, cx: &mut Context<Self>) {
        self.expanded_round = if self.expanded_round.as_deref() == Some(key.as_str()) {
            None
        } else {
            Some(key)
        };
        cx.notify();
    }
}

fn control(id: String, label: String, element: impl IntoElement) -> impl IntoElement {
    div()
        .id(format!("{id}-control"))
        .test_support()
        .aria_label(label)
        .child(element)
}

fn merge_history(previous: Option<&HistoryView>, page: HistoryView) -> HistoryView {
    let Some(previous) = previous else {
        return page;
    };
    let rows = append_history_rows(&previous.rows, &page);
    let status = if rows.is_empty() {
        page.status.clone()
    } else {
        format!("本页 {} 条 · 已加载 {} 条", page.rows.len(), rows.len())
    };
    HistoryView {
        status,
        tone: page.tone,
        rows: rows.clone(),
        sources: page.sources,
        earlier: page.earlier,
        empty: rows.is_empty(),
        note: page.note,
    }
}

impl Render for LogsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let stacked = window.viewport_size().width < crate::app::theme::metric(cx, 840., 840.)
            || window.viewport_size().height < crate::app::theme::metric(cx, 620., 620.);
        let content: AnyElement = match self.tab {
            LogsTab::Live => self.render_live(stacked, cx),
            LogsTab::History => self.render_history(stacked, cx),
            LogsTab::LoginRounds => self.render_rounds(stacked, cx),
        };

        v_flex()
            .id("page-logs")
            .test_support()
            .aria_label("运行日志")
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(stacked, |root| {
                root.overflow_y_scroll().track_scroll(&self.page_scroll)
            })
            .child(
                div().px_5().pt_4().pb_2().flex_shrink_0().child(
                    PageHeader::new("page-logs-header", "运行日志")
                        .actions(h_flex().when(
                            self.tab != LogsTab::LoginRounds || self.exporting.is_some(),
                            |bar| {
                                bar.child(
                                    Button::new("logs-export")
                                        .label(match &self.exporting {
                                            Some(job) if job.is_cancelled() => "正在取消…",
                                            Some(_) => "取消导出",
                                            None => "导出日志",
                                        })
                                        .on_click(
                                            cx.listener(|page, _, _, cx| page.export_logs(cx)),
                                        ),
                                )
                            },
                        ))
                        .when(!stacked, |h| {
                            h.description("实时流、历史检索与本机 UM 登录轮次。")
                        }),
                ),
            )
            .when_some(self.export_status.clone(), |root, msg| {
                root.child(div().px_6().text_sm().child(msg))
            })
            .child(
                div()
                    .px_5()
                    .pb_3()
                    .flex_shrink_0()
                    .child(self.render_tabs(cx)),
            )
            .child(
                div()
                    .when(!stacked, |d| d.flex_1().min_h_0())
                    .when(stacked, |d| d.flex_shrink_0())
                    .w_full()
                    .px_5()
                    .pb_4()
                    .child(content),
            )
    }
}

fn request_id(text: &str) -> Option<String> {
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(text) {
        return json
            .get("request_id")?
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
    }
    let mut words = text.split_whitespace();
    words.find(|w| *w == "request_summary")?;
    words
        .next()
        .filter(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_owned)
}
fn request_link(id: String, compact: bool, cx: &mut Context<LogsPage>) -> AnyElement {
    Button::new(format!("log-request-{id}"))
        .compact()
        .accessibility_label("查看请求")
        .when(!compact, |button| button.label("查看请求"))
        .when(compact, |button| {
            button
                .ghost()
                .icon(gpui_kit::component::IconName::ArrowRight)
                .tooltip("查看请求")
        })
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(crate::app::evidence::Target::Request(id.clone()))
        }))
        .into_any_element()
}
