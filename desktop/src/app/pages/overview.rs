//! The overview page (#170): three status cards, the live pulse strip, the usage
//! trend chart and the recent issues.
//!
//! Reads go through [`OverviewSources`] so the GPUI window test injects fake
//! clients. Every failed read keeps its own reason; the first read shows skeletons
//! instead of a full-page spinner. The restart confirmation runs on the test
//! scheduler's clock; the background restart reuses `GatewaySupervisor::restart`.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod analytics;
mod protection;
mod toolbar;
pub(crate) use protection::Operation;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, Styled, Window,
};
use serde_json::Value;

use crate::account::{AuthAdmin, AuthStatus, HttpAuthAdmin, LoadOutcome, VerifyReport};
use crate::app::components::{
    access_modal::{AccessModal, HttpConnectivityProbe},
    copy_button::CopyButton,
    page_header::PageHeader,
    section_card::SectionCard,
    status_card::StatusCard,
    status_dot::{StatusDot, StatusTone},
    usage_chart::{self, ChartMetric, ChartMode, SampleDirection, UsageChart},
};
use crate::app::services::Services;
use crate::app::RequestPreset;
use crate::config::{RequestResult, TimeRange};
use crate::gateway::ControlToken;
use crate::gateway::{GatewayState, StopReason};
use crate::maintenance::{action_result, read_records, Action, MenuState, RecordsView};
use crate::overview::{
    read_fault_history, read_overview_with_status, status_line, FaultHistory, Overview, Probe,
    ProbeFailure, Tone,
};
use crate::recent_issues::{
    issue_sources_from_error, issue_sources_from_today, read_login_rounds, HttpLoginRoundsReader,
    IssueSources, LoginRounds, LoginRoundsReader, ModelIssues,
};
use crate::um_service::ServiceView;
use crate::usage::{
    request_summary, usage_failure, usage_view, Coverage, Range, RequestSource, RequestSummary,
    UsageView,
};
use um_console::local_um::{desktop_overview, DesktopOverview, UmQueryError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageEvent {
    /// The first-open 「配置账号」 entry asks the shell for the settings page.
    ConfigureAccount,
    SignedOut,
    AccountChanged,
    InitialAuth(crate::account::AuthState),
    /// The recent-issues 「查看证据」 entry asks for the request page.
    OpenRequests(RequestPreset),
    OpenLogin(crate::recent_issues::LoginEvidence),
}

impl EventEmitter<PageEvent> for OverviewPage {}

#[derive(Clone)]
pub struct OverviewSources {
    pub probe: Arc<dyn Probe + Send + Sync>,
    pub auth: Arc<dyn AuthAdmin>,
    pub login_rounds: Arc<dyn LoginRoundsReader>,
}

pub trait MaintenanceRecordsReader: Send + Sync {
    fn read(
        &self,
        base_url: String,
        token: String,
    ) -> Pin<Box<dyn Future<Output = RecordsView> + Send>>;
}

struct HttpMaintenanceRecordsReader;

impl MaintenanceRecordsReader for HttpMaintenanceRecordsReader {
    fn read(
        &self,
        base_url: String,
        token: String,
    ) -> Pin<Box<dyn Future<Output = RecordsView> + Send>> {
        Box::pin(async move {
            let api = crate::maintenance::HttpRecordsApi::new();
            read_records(&api, &base_url, &token)
        })
    }
}

struct CapturingProbe {
    inner: Arc<dyn Probe + Send + Sync>,
    last: Mutex<Option<Result<Value, ProbeFailure>>>,
}

impl CapturingProbe {
    fn new(inner: Arc<dyn Probe + Send + Sync>) -> Self {
        Self {
            inner,
            last: Mutex::new(None),
        }
    }

    fn last(&self) -> Option<Value> {
        self.last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|result| result.as_ref().ok().cloned())
    }
}

impl Probe for CapturingProbe {
    fn get_json(&self, url: &str) -> Result<Value, String> {
        self.inner.get_json(url)
    }

    fn get_json_typed(&self, url: &str) -> Result<Value, ProbeFailure> {
        let result = self.inner.get_json_typed(url);
        *self
            .last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result.clone());
        result
    }
}

struct OverviewRead {
    now: i64,
    snapshot: ReadSnapshot,
    overview: Overview,
    health: Option<Value>,
    usage: UsageView,
    scope: RequestSummary,
    issues: IssueSources,
    faults: FaultHistory,
}

struct LedgerSnapshot {
    usage: UsageView,
    scope: RequestSummary,
    issues: IssueSources,
}

fn ledger_snapshot_from_overview(
    overview: Result<DesktopOverview, UmQueryError>,
    login: &LoginRounds,
    service: Option<&ServiceView>,
) -> LedgerSnapshot {
    match overview {
        Ok(overview) => LedgerSnapshot {
            usage: usage_view(&overview.trend),
            scope: request_summary(&overview.summary, &overview.model_speeds),
            issues: issue_sources_from_today(
                overview.today_status,
                &overview.today_note,
                &overview.today_counts,
                login,
                service,
            ),
        },
        Err(error) => {
            let error = error.to_string();
            LedgerSnapshot {
                usage: usage_failure(&error),
                scope: RequestSummary::default(),
                issues: issue_sources_from_error(&error, login, service),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadSnapshot {
    source: RequestSource,
    range: Range,
    service_epoch: u64,
    status_revision: u64,
    base_url: String,
    gateway_status: crate::gateway::GatewayStatus,
}

impl ReadSnapshot {
    fn same_instance(&self, services: &Services) -> bool {
        self.base_url == services.base_url()
            && self.gateway_status.confirms_running_at(&self.base_url)
            && *services.gateway.lock().unwrap_or_else(|p| p.into_inner()) == self.gateway_status
            && self.status_revision == crate::gateway::status_revision(&self.base_url)
    }

    fn for_maintenance(services: &Services) -> Option<Self> {
        // A restart advances the revision before it publishes Running. Never
        // pair that new revision with the previous status or wait on the UI.
        let _owner = services.supervisor.try_lock().ok()?;
        Self::current(services).filter(|s| s.gateway_status.confirms_running_at(&s.base_url))
    }

    fn current(services: &Services) -> Option<Self> {
        for _ in 0..3 {
            let base_url = services.base_url();
            let status_revision = crate::gateway::status_revision(&base_url);
            let service_epoch = services.refresh_epoch();
            let gateway_status = services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if services.base_url() == base_url
                && status_revision == crate::gateway::status_revision(&base_url)
                && service_epoch == services.refresh_epoch()
                && services
                    .gateway
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
                    == gateway_status
            {
                return Some(Self {
                    source: services.request_source(),
                    range: Range::from_index(
                        services.config_snapshot().settings.usage_range.index(),
                    ),
                    service_epoch,
                    status_revision,
                    base_url,
                    gateway_status,
                });
            }
        }
        None
    }
}

#[derive(Default)]
struct MaintenanceStatus {
    sequence: Arc<AtomicU64>,
    message: Option<String>,
}

impl MaintenanceStatus {
    fn begin(&mut self, action: Action) -> u64 {
        self.message = Some(format!("{}：正在执行…", action.label()));
        self.sequence.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
    }

    fn finish(&mut self, request: u64, message: String) {
        if self.sequence.load(Ordering::SeqCst) == request {
            self.message = Some(message);
        }
    }
}

// 按需登录可能从核验继续到登录或重读状态，每次调用都要确认原实例和操作仍有效。
struct MaintenanceAuth<'a> {
    inner: &'a dyn AuthAdmin,
    current: &'a (dyn Fn() -> bool + Sync),
}

impl MaintenanceAuth<'_> {
    fn check(&self) -> Result<(), String> {
        if (self.current)() {
            Ok(())
        } else {
            Err("本机网关或维护操作已变化".into())
        }
    }
}

impl AuthAdmin for MaintenanceAuth<'_> {
    fn read_status(&self, base: &str, token: &ControlToken) -> Result<AuthStatus, String> {
        self.check()?;
        self.inner.read_status(base, token)
    }

    fn verify(&self, base: &str, token: &ControlToken) -> Result<VerifyReport, String> {
        self.check()?;
        self.inner.verify(base, token)
    }

    fn start_visible_login(&self, base: &str, token: &ControlToken) -> Result<AuthStatus, String> {
        self.check()?;
        self.inner.start_visible_login(base, token)
    }
}

enum RestartState {
    Idle,
    Confirming { remaining: u8 },
    Restarting,
    Failed(String),
}

pub struct OverviewPage {
    page_scroll: gpui_kit::ScrollHandle,
    services: Arc<Services>,
    sources: OverviewSources,
    /// The page clock; a test pins it with [`Self::refresh_at`].
    now: i64,
    projection: Option<std::rc::Rc<usage_chart::Projection>>,
    expand_models: bool,
    spotlight: Option<usize>,
    last_refresh: Option<i64>,
    started: bool,
    reading: bool,
    stale_retries: u8,
    pending: bool,
    loaded_once: bool,
    overview: Option<Overview>,
    health: Option<Value>,
    usage: Option<UsageView>,
    source: RequestSource,
    scope: RequestSummary,
    legend_scroll: gpui_kit::ScrollHandle,
    hidden_models: std::collections::HashSet<String>,
    scope_error: Option<String>,
    issues: Option<IssueSources>,
    model_issues: ModelIssues,
    faults: Option<FaultHistory>,
    range: Range,
    metric: ChartMetric,
    mode: ChartMode,
    hovered: Option<usize>,
    pinned: Option<usize>,
    chart_focus: FocusHandle,
    restart: RestartState,
    copy_base: Entity<CopyButton>,
    copy_v1: Entity<CopyButton>,
    access_modal: Entity<AccessModal>,
    candidate: Option<Arc<crate::gateway::change::Candidate>>,
    protection: Option<protection::Protection>,
    maintenance_open: bool,
    maintenance_confirm: Option<i32>,
    manual_refresh: bool,
    maintenance: MaintenanceStatus,
    records_open: bool,
    records: Option<RecordsView>,
    records_reader: Arc<dyn MaintenanceRecordsReader>,
    records_request: u64,
    records_pending: Option<u64>,
}

impl OverviewPage {
    pub fn new(cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        let sources = OverviewSources {
            probe: Arc::new(crate::overview::HttpProbe::new()),
            auth: Arc::new(HttpAuthAdmin::new()),
            login_rounds: Arc::new(HttpLoginRoundsReader::new()),
        };
        Self::new_with_sources(cx, services, sources)
    }

    pub fn new_with_sources(
        cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: OverviewSources,
    ) -> Self {
        Self::new_with_sources_and_records(
            cx,
            services,
            sources,
            Arc::new(HttpMaintenanceRecordsReader),
        )
    }

    pub fn new_with_sources_and_records(
        cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: OverviewSources,
        records_reader: Arc<dyn MaintenanceRecordsReader>,
    ) -> Self {
        let base = services.base_url();
        let v1 = format!("{base}/v1");
        let copy_base = cx.new(|cx| {
            CopyButton::new("overview-address-base-copy", base, cx).named("复制网关地址")
        });
        let copy_v1 = cx.new(|cx| {
            CopyButton::new("overview-address-v1-copy", v1, cx).named("复制模型 API 地址")
        });
        let access_modal = cx.new(|cx| {
            AccessModal::new(cx, services.clone(), Arc::new(HttpConnectivityProbe::new()))
        });
        let chart_focus = cx.focus_handle();
        Self {
            page_scroll: Default::default(),
            services,
            sources,
            now: chrono::Utc::now().timestamp_millis(),
            projection: None,
            expand_models: false,
            spotlight: None,
            last_refresh: None,
            started: false,
            reading: false,
            stale_retries: 0,
            pending: false,
            loaded_once: false,
            overview: None,
            health: None,
            usage: None,
            source: RequestSource::All,
            scope: Default::default(),
            legend_scroll: Default::default(),
            hidden_models: Default::default(),
            scope_error: None,
            issues: None,
            model_issues: ModelIssues::new(None, None),
            faults: None,
            range: Range::Today,
            metric: ChartMetric::Tokens,
            mode: ChartMode::Line,
            hovered: None,
            pinned: None,
            chart_focus,
            restart: RestartState::Idle,
            copy_base,
            copy_v1,
            access_modal,
            candidate: None,
            protection: None,
            maintenance_open: false,
            maintenance_confirm: None,
            manual_refresh: false,
            maintenance: MaintenanceStatus::default(),
            records_open: false,
            records: None,
            records_reader,
            records_request: 0,
            records_pending: None,
        }
    }

    pub(crate) fn last_refresh(&self) -> Option<i64> {
        self.last_refresh
    }

    pub(crate) fn sync_source(&mut self, cx: &mut Context<Self>) {
        let next = self.services.request_source();
        if next != self.source {
            self.source = next;
            self.pinned = None;
            self.hovered = None;
            self.hidden_models.clear();
            self.expand_models = false;
            self.projection = None;
            self.spotlight = None;
            self.refresh_at(self.now, cx);
        }
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    /// Starts the refresh loop. `ConsoleApp` calls this once; the constructor
    /// never spawns a loop that would keep tests awake.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        let initial_base_url = self.services.base_url();
        let mut last_publication = Some((
            initial_base_url.clone(),
            crate::gateway::status_revision(&initial_base_url),
        ));
        self.refresh_now(cx);

        let services = Arc::clone(&self.services);
        cx.spawn(async move |this, cx| {
            let mut ticks: u32 = 0;
            let mut last_epoch = None;
            let mut was_paused = false;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let Some(entity) = this.upgrade() else {
                    break;
                };
                if services.is_paused() {
                    was_paused = true;
                    ticks = 0;
                    continue;
                }
                let epoch = services.refresh_epoch();
                let epoch_changed = last_epoch != Some(epoch);
                last_epoch = Some(epoch);
                let base_url = services.base_url();
                let publication = (base_url.clone(), crate::gateway::status_revision(&base_url));
                let status_changed = last_publication.as_ref() != Some(&publication);
                last_publication = Some(publication);
                let retry_pending = entity.update(cx, |page, _| page.pending && !page.reading);
                let seconds = services.config_snapshot().settings.auto_refresh.seconds();
                let due = was_paused
                    || epoch_changed
                    || status_changed
                    || retry_pending
                    || (seconds > 0 && ticks >= seconds as u32 * 5);
                if due {
                    was_paused = false;
                    ticks = 0;
                    entity.update(cx, |page, cx| page.refresh_now(cx));
                } else {
                    ticks = ticks.saturating_add(1);
                }
            }
        })
        .detach();
    }

    /// Reads once immediately with the current clock. Tests that need a fixed
    /// Beijing noon call [`Self::refresh_at`] instead.
    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.refresh_at(chrono::Utc::now().timestamp_millis(), cx);
    }

    /// Reads once at the given epoch. The usage trend and the recent issues
    /// share the same `now`, so a page read cannot straddle Beijing midnight.
    pub fn refresh_at(&mut self, now: i64, cx: &mut Context<Self>) {
        self.now = now;
        let base = self.services.base_url();
        if self.reading {
            self.sync_address_buttons(base, cx);
            self.pending = true;
            return;
        }
        self.stale_retries = 0;
        self.begin_read(now, cx);
    }

    fn sync_address_buttons(&mut self, base: String, cx: &mut Context<Self>) {
        self.copy_base.update(cx, |button, cx| {
            button.set_text(base.clone(), cx);
        });
        self.copy_v1.update(cx, |button, cx| {
            button.set_text(format!("{base}/v1"), cx);
        });
    }

    fn begin_read(&mut self, now: i64, cx: &mut Context<Self>) {
        self.reading = true;
        self.pending = false;
        let services = Arc::clone(&self.services);
        let sources = self.sources.clone();
        let Some(snapshot) = ReadSnapshot::current(&services) else {
            self.retry_stale_read(cx);
            return;
        };
        let base = snapshot.base_url.clone();
        self.sync_address_buttons(base.clone(), cx);
        let ledger = services.paths.usage_log.clone();
        let faults_path = services.paths.upstream_faults.clone();
        let range = snapshot.range;
        self.range = range;
        let source = snapshot.source;
        let read_services = Arc::clone(&services);

        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    if ReadSnapshot::current(&read_services).as_ref() != Some(&snapshot) {
                        return None;
                    }
                    let probe = CapturingProbe::new(sources.probe.clone());
                    let overview =
                        read_overview_with_status(&probe, &base, &snapshot.gateway_status);
                    let health = probe.last();
                    if ReadSnapshot::current(&read_services).as_ref() != Some(&snapshot) {
                        return None;
                    }
                    let ledger_overview = desktop_overview(
                        &ledger,
                        range.key(),
                        range.query_time(now),
                        now as f64,
                        source,
                    );
                    if ReadSnapshot::current(&read_services).as_ref() != Some(&snapshot) {
                        return None;
                    }
                    let token = snapshot
                        .gateway_status
                        .confirms_running_at(&base)
                        .then(|| read_services.control_token());
                    if ReadSnapshot::current(&read_services).as_ref() != Some(&snapshot) {
                        return None;
                    }
                    let login = match token.as_ref() {
                        Some(Ok(token)) => {
                            read_login_rounds(&*sources.login_rounds, &base, token.expose())
                        }
                        Some(Err(reason)) => LoginRounds::Unavailable(reason.clone()),
                        None => {
                            LoginRounds::NotRead("本机网关未确认运行，未读取登录记录".to_string())
                        }
                    };
                    let service = service_view(&overview);
                    let ledger_snapshot =
                        ledger_snapshot_from_overview(ledger_overview, &login, Some(&service));
                    let faults = read_fault_history(&faults_path);
                    Some(OverviewRead {
                        now,
                        snapshot,
                        overview,
                        health,
                        usage: ledger_snapshot.usage,
                        scope: ledger_snapshot.scope,
                        issues: ledger_snapshot.issues,
                        faults,
                    })
                })
                .await;
            this.update(cx, |page, cx| match read {
                Some(read) => page.finish_read(read, cx),
                None => page.cancel_stale_read(cx),
            })
            .ok();
        })
        .detach();
    }

    fn cancel_stale_read(&mut self, cx: &mut Context<Self>) {
        self.retry_stale_read(cx);
    }

    fn retry_stale_read(&mut self, cx: &mut Context<Self>) {
        self.reading = false;
        if self.stale_retries < 2 {
            self.stale_retries = self.stale_retries.saturating_add(1);
            self.begin_read(self.now, cx);
        } else {
            self.pending = true;
            cx.notify();
        }
    }

    fn finish_read(&mut self, read: OverviewRead, cx: &mut Context<Self>) {
        if ReadSnapshot::current(&self.services).as_ref() != Some(&read.snapshot) {
            self.cancel_stale_read(cx);
            return;
        }
        self.last_refresh = Some(read.now);
        self.overview = Some(read.overview);
        self.health = read.health;
        if !matches!(
            read.snapshot.gateway_status.state,
            crate::gateway::GatewayState::Starting
        ) {
            let state = if read
                .snapshot
                .gateway_status
                .confirms_running_at(&read.snapshot.base_url)
            {
                match health_field(self.health.as_ref(), &["authentication", "state"])
                    .and_then(Value::as_str)
                {
                    Some("expired" | "missing" | "unconfigured") => {
                        crate::account::AuthState::NeedsLogin
                    }
                    Some(value) => crate::account::AuthState::from_gateway(value),
                    None => crate::account::AuthState::Unknown,
                }
            } else {
                crate::account::AuthState::Unknown
            };
            cx.emit(PageEvent::InitialAuth(state));
        }
        // A stationary mouse does not re-enter its legend row on refresh.
        // Follow the model even if a new sample changes its rank.
        let updated = std::rc::Rc::new(usage_chart::Projection::new(
            &read.usage.by_model,
            self.metric,
            &self.hidden_models,
            self.expand_models,
        ));
        self.spotlight = self.spotlight.and_then(|i| {
            let old = self.projection.as_ref()?.series.get(i)?;
            updated
                .visible()
                .find_map(|(index, candidate)| candidate.same_model(old).then_some(index))
        });
        if !self.hidden_models.is_empty() {
            let present: std::collections::HashSet<_> = updated
                .series
                .iter()
                .flat_map(|series| series.members.iter().map(String::as_str))
                .collect();
            self.hidden_models
                .retain(|name| present.contains(name.as_str()));
        }
        self.projection = Some(updated);
        if self.pinned.is_some_and(|i| {
            !read
                .usage
                .buckets
                .get(i)
                .is_some_and(|b| usage_chart::has_sample(b, self.metric))
        }) {
            self.pinned = None;
        }
        self.usage = Some(read.usage);
        self.scope = read.scope;
        self.issues = Some(read.issues);
        self.faults = Some(read.faults);
        self.stale_retries = 0;
        self.loaded_once = true;
        self.reading = false;
        if self.pending {
            self.pending = false;
            self.begin_read(self.now, cx);
        } else {
            self.manual_refresh = false;
        }
        cx.notify();
    }

    fn restart_gateway(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.restart, RestartState::Confirming { .. }) {
            self.restart = RestartState::Restarting;
            self.protect(Operation::Restart, window, cx);
            return;
        }
        if matches!(self.restart, RestartState::Restarting) {
            return;
        }
        self.restart = RestartState::Confirming { remaining: 3 };
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            for remaining in (0..=2).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = weak
                    .update(cx, |page, cx| {
                        if !matches!(page.restart, RestartState::Confirming { .. }) {
                            return false;
                        }
                        page.restart = if remaining == 0 {
                            RestartState::Idle
                        } else {
                            RestartState::Confirming { remaining }
                        };
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn cancel_restart(&mut self, cx: &mut Context<Self>) {
        self.restart = RestartState::Idle;
        cx.notify();
    }

    #[cfg(windows)]
    pub(crate) fn tray_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.danger() && !self.maintenance_open {
            self.toggle_maintenance(window, cx);
        }
        self.choose_maintenance(action, cx);
    }

    fn toggle_maintenance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.maintenance_open {
            self.maintenance_open = false;
            self.maintenance_confirm = None;
            window.close_dialog(cx);
            cx.notify();
            return;
        }
        self.maintenance_open = true;
        let weak = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let Some(this) = weak.upgrade() else {
                return dialog.title("维护");
            };
            let page = this.read(cx);
            let state = page
                .services
                .gateway
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .state
                .clone();
            let menu = crate::maintenance::menu(&MenuState::new(&state, None, None));
            let confirm = page.maintenance_confirm.and_then(|index| {
                menu.items
                    .iter()
                    .find(|item| item.action.index() == index)
                    .map(|item| {
                        (
                            index,
                            item.confirm.title.clone(),
                            item.confirm.body.clone(),
                            item.confirm.label.clone(),
                            item.action,
                        )
                    })
            });
            let mut body = v_flex()
                .id("overview-maintenance-menu")
                .test_support()
                .aria_label("维护菜单")
                .gap_2();
            for item in &menu.items {
                let action = item.action;
                let index = action.index();
                let mut button = Button::new(format!("overview-maintenance-action-{index}-button"))
                    .compact()
                    .label(item.label.clone())
                    .disabled(!item.enabled);
                if action.danger() {
                    button = button.danger();
                }
                let weak = weak.clone();
                body = body.child(v_flex().gap_1().child(button.on_click(move |_, _, cx| {
                    if let Some(this) = weak.upgrade() {
                        this.update(cx, |page, cx| page.choose_maintenance(action, cx));
                    }
                })));
            }
            if let Some((index, title, body_text, label, action)) = confirm {
                let weak_confirm = weak.clone();
                let weak_cancel = weak.clone();
                body = body.child(
                    v_flex()
                        .id(format!("overview-maintenance-confirm-{index}"))
                        .test_support()
                        .aria_label(title.clone())
                        .gap_2()
                        .rounded_md()
                        .border_1()
                        .p_2()
                        .child(div().font_semibold().child(title))
                        .child(div().text_sm().child(body_text))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new(format!(
                                        "overview-maintenance-confirm-{index}-button"
                                    ))
                                    .danger()
                                    .compact()
                                    .label(label)
                                    .on_click(
                                        move |_, window, cx| {
                                            if let Some(this) = weak_confirm.upgrade() {
                                                this.update(cx, |page, cx| {
                                                    if action.danger() {
                                                        page.maintenance_confirm = None;
                                                        page.protect(
                                                            if action == Action::Stop {
                                                                Operation::Stop
                                                            } else {
                                                                Operation::Restart
                                                            },
                                                            window,
                                                            cx,
                                                        );
                                                    } else {
                                                        page.execute_maintenance(action, cx)
                                                    }
                                                });
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(format!(
                                        "overview-maintenance-cancel-{index}-button"
                                    ))
                                    .ghost()
                                    .compact()
                                    .label("取消")
                                    .on_click(
                                        move |_, _, cx| {
                                            if let Some(this) = weak_cancel.upgrade() {
                                                this.update(cx, |page, cx| {
                                                    page.cancel_maintenance(cx)
                                                });
                                            }
                                        },
                                    ),
                                ),
                        ),
                );
            }
            let weak_records = weak.clone();
            body = body.child(
                Button::new("overview-maintenance-records-button")
                    .ghost()
                    .compact()
                    .label("维护记录")
                    .on_click(move |_, _, cx| {
                        if let Some(this) = weak_records.upgrade() {
                            this.update(cx, |page, cx| page.toggle_records(cx));
                        }
                    }),
            );
            if let Some(result) = page.maintenance.message.clone() {
                body = body.child(
                    div()
                        .id("overview-maintenance-result")
                        .test_support()
                        .aria_label(result.clone())
                        .text_xs()
                        .child(result),
                );
            }
            if page.records_open {
                let status = if page.records_pending.is_some() {
                    "正在读取维护记录…".to_string()
                } else {
                    page.records
                        .as_ref()
                        .map(|records| records.status.clone())
                        .unwrap_or_else(|| "尚未读取维护记录".to_string())
                };
                let mut panel = v_flex()
                    .id("overview-maintenance-records-panel")
                    .test_support()
                    .aria_label(status.clone())
                    .gap_1()
                    .child(div().text_xs().child(status));
                if let Some(records) = page.records.as_ref() {
                    for (index, row) in records.rows.iter().enumerate() {
                        panel = panel.child(
                            v_flex()
                                .id(format!("overview-maintenance-record-{index}"))
                                .test_support()
                                .aria_label(row.action.clone())
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(format!(
                                            "{} · {} · {}",
                                            row.at, row.action, row.state
                                        )),
                                )
                                .child(div().text_xs().child(row.result.clone())),
                        );
                    }
                }
                body = body.child(panel);
            }
            dialog.title("维护").width(px(420.)).child(body)
        });
        cx.notify();
    }

    fn choose_maintenance(&mut self, action: Action, cx: &mut Context<Self>) {
        if action.danger() {
            self.maintenance_confirm = Some(action.index());
            cx.notify();
            return;
        }
        self.execute_maintenance(action, cx);
    }

    fn cancel_maintenance(&mut self, cx: &mut Context<Self>) {
        self.maintenance_confirm = None;
        cx.notify();
    }

    fn execute_maintenance(&mut self, action: Action, cx: &mut Context<Self>) {
        self.maintenance_confirm = None;
        let request = self.maintenance.begin(action);
        let sequence = Arc::clone(&self.maintenance.sequence);
        let services = Arc::clone(&self.services);
        let auth = Arc::clone(&self.sources.auth);
        let original = if matches!(action, Action::Verify | Action::Login) {
            let Some(snapshot) = ReadSnapshot::for_maintenance(&services) else {
                self.maintenance.finish(
                    request,
                    action_result(action, Err("本机网关未确认运行，未发送请求".into())).status,
                );
                cx.notify();
                return;
            };
            Some(snapshot)
        } else {
            None
        };
        cx.spawn(async move |this, cx| {
            let target = original.clone();
            let outcome = cx
                .background_spawn(async move {
                    match action {
                        Action::Verify | Action::Login => {
                            let Some(snapshot) = target else {
                                return Err("本机网关未确认运行，未发送请求".to_string());
                            };
                            let base = &snapshot.base_url;
                            let current = || {
                                sequence.load(Ordering::SeqCst) == request
                                    && snapshot.same_instance(&services)
                            };
                            let guarded = MaintenanceAuth {
                                inner: &*auth,
                                current: &current,
                            };
                            guarded.check()?;
                            let token = services.control_token()?;
                            if action == Action::Verify {
                                return guarded.verify(base, &token).map(|report| {
                                    report
                                        .reason_label()
                                        .unwrap_or_else(|| "核验完成".to_string())
                                });
                            }
                            let status = guarded.read_status(base, &token).ok();
                            if let Some(active) = status
                                .as_ref()
                                .filter(|s| s.state == crate::account::AuthState::LoggingIn)
                            {
                                return Ok(active.label.clone());
                            }
                            let login = crate::account::on_demand_login(
                                &guarded,
                                base,
                                &token,
                                status.as_ref(),
                            );
                            let (message, tone) = crate::account::on_demand_message(&login);
                            if tone == Tone::Bad {
                                Err(message)
                            } else {
                                Ok(message)
                            }
                        }
                        Action::Stop | Action::Restart => Err("请使用在途请求保护操作".into()),
                        Action::Start => {
                            let supervisor = Arc::clone(&services.supervisor);
                            let gateway = Arc::clone(&services.gateway);
                            let mut guard = supervisor
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            let Some(supervisor) = guard.as_mut() else {
                                return Err("网关监督不可用".to_string());
                            };
                            let status = supervisor.start_or_attach();
                            *gateway
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) = status.clone();
                            crate::gateway::bump_status_revision(&status.base_url);
                            services.bump_refresh();
                            let succeeded = matches!(status.state, GatewayState::Running { .. });
                            if succeeded {
                                Ok(status.state.value().to_string())
                            } else {
                                Err(status.card().detail)
                            }
                        }
                    }
                })
                .await;
            this.update(cx, |page, cx| {
                let message = if original
                    .as_ref()
                    .is_some_and(|s| !s.same_instance(&page.services))
                {
                    "本机网关已变化，已忽略上一次操作的结果".to_string()
                } else {
                    action_result(action, outcome).status
                };
                page.maintenance.finish(request, message);
                if action == Action::Start {
                    page.refresh_now(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn toggle_records(&mut self, cx: &mut Context<Self>) {
        self.records_open = !self.records_open;
        if self.records_open {
            self.read_maintenance_records(cx);
        }
        cx.notify();
    }

    fn read_maintenance_records(&mut self, cx: &mut Context<Self>) {
        self.records_request = self.records_request.wrapping_add(1);
        let request = self.records_request;
        let Some(snapshot) = ReadSnapshot::current(&self.services) else {
            self.records_pending = None;
            self.records = Some(records_unconfirmed());
            cx.notify();
            return;
        };
        if !snapshot
            .gateway_status
            .confirms_running_at(&snapshot.base_url)
        {
            self.records_pending = None;
            self.records = Some(records_unconfirmed());
            cx.notify();
            return;
        }
        self.records_pending = Some(request);
        self.records = None;
        let services = Arc::clone(&self.services);
        let reader = Arc::clone(&self.records_reader);
        cx.spawn(async move |this, cx| {
            let view = cx
                .background_spawn(async move {
                    if !confirms_current_gateway(&services, &snapshot) {
                        return None;
                    }
                    let token = match services.control_token() {
                        Ok(token) => token,
                        Err(error) => {
                            if !confirms_current_gateway(&services, &snapshot) {
                                return None;
                            }
                            return Some((snapshot, RecordsView::failure(error)));
                        }
                    };
                    if !confirms_current_gateway(&services, &snapshot) {
                        return None;
                    }
                    let view = reader
                        .read(snapshot.base_url.clone(), token.expose().to_string())
                        .await;
                    Some((snapshot, view))
                })
                .await;
            this.update(cx, |page, cx| {
                page.finish_maintenance_records(request, view, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_maintenance_records(
        &mut self,
        request: u64,
        outcome: Option<(ReadSnapshot, RecordsView)>,
        cx: &mut Context<Self>,
    ) {
        if self.records_pending != Some(request) {
            return;
        }
        self.records_pending = None;
        self.records = Some(match outcome {
            Some((snapshot, view)) if confirms_current_gateway(&self.services, &snapshot) => view,
            _ => records_unconfirmed(),
        });
        cx.notify();
    }

    pub(crate) fn update_model_issues(&mut self, issues: ModelIssues, cx: &mut Context<Self>) {
        if self.model_issues != issues {
            self.model_issues = issues;
            cx.notify();
        }
    }
}

fn confirms_current_gateway(services: &Services, snapshot: &ReadSnapshot) -> bool {
    snapshot
        .gateway_status
        .confirms_running_at(&snapshot.base_url)
        && ReadSnapshot::current(services).as_ref() == Some(snapshot)
}

fn records_unconfirmed() -> RecordsView {
    RecordsView {
        status: "本机网关未确认运行，未读取维护记录".to_string(),
        tone: Tone::Warn,
        not_applicable: false,
        empty: false,
        failed: false,
        detail: String::new(),
        rows: Vec::new(),
    }
}

fn service_view(overview: &Overview) -> ServiceView {
    let gateway = &overview.gateway;
    ServiceView {
        state: gateway.value.clone(),
        detail: gateway.detail.clone(),
        tone: gateway.tone,
        checked_at: "最近刷新".to_string(),
        gateway_missing: gateway.value == "不可用",
        gateway_detail: if gateway.value == "不可用" {
            gateway.detail.clone()
        } else {
            String::new()
        },
        can_start_gateway: false,
    }
}

fn recovery_label(state: Option<&str>) -> String {
    match state {
        None => "暂无".to_string(),
        Some("idle") => "空闲".to_string(),
        Some("running") => "自动重登中".to_string(),
        Some("waiting") => "等待自动重登".to_string(),
        Some("exhausted") => "自动重登已用尽".to_string(),
        Some(other) => other.to_string(),
    }
}

fn auth_label(state: Option<&str>) -> String {
    match state {
        None => "暂无".to_string(),
        Some("valid") => "已登录".to_string(),
        Some("expired") | Some("needs_login") => "需要登录".to_string(),
        Some("missing") | Some("unconfigured") => "尚未登录".to_string(),
        Some("logging_in") => "登录中".to_string(),
        Some("failed") => "登录失败".to_string(),
        Some(other) => other.to_string(),
    }
}

fn health_field<'a>(health: Option<&'a Value>, path: &[&str]) -> Option<&'a Value> {
    let mut value = health?;
    for key in path {
        value = value.get(*key)?;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CatalogView, ModelRow, ProbeHistoryRow, ProbeRow, ProbeView};
    use crate::recent_issues::read_issue_sources;
    use crate::recent_issues::test_status::{login_ok, running_service};
    use crate::usage::ledger_fixture::{ledger_row, sample_time, write_rows};
    use crate::usage::{read_scoped_requests, scoped_usage};
    use std::path::PathBuf;

    fn status(state: crate::gateway::GatewayState) -> crate::gateway::GatewayStatus {
        crate::gateway::GatewayStatus {
            state,
            port: 7999,
            base_url: "http://127.0.0.1:7999".to_string(),
            supervision_log: PathBuf::from("desktop.log"),
        }
    }

    fn clean_catalog() -> CatalogView {
        CatalogView {
            status: "UM 目录共 1 个模型".to_string(),
            tone: Tone::Neutral,
            stale: false,
            empty: false,
            models: vec![ModelRow {
                id: "fixture-model".to_string(),
                name: "Fixture".to_string(),
                context: "未知".to_string(),
                efforts: "未知".to_string(),
                last_test: "未测".to_string(),
                detail: String::new(),
            }],
        }
    }

    fn clean_probe() -> ProbeView {
        ProbeView {
            status: "尚未执行上下文探测".to_string(),
            tone: Tone::Neutral,
            running: false,
            stop_requested: false,
            progress: String::new(),
            budget: "请求预算：不可用".to_string(),
            rows: Vec::<ProbeRow>::new(),
            history: Vec::<ProbeHistoryRow>::new(),
        }
    }

    fn assert_snapshot_matches_legacy(
        ledger: &std::path::Path,
        range: Range,
        now: i64,
        source: RequestSource,
        login: &LoginRounds,
        service: &ServiceView,
    ) -> (LedgerSnapshot, crate::recent_issues::RecentIssues) {
        let overview = um_console::local_um::desktop_overview(
            ledger,
            range.key(),
            range.query_time(now),
            now as f64,
            source,
        )
        .expect("desktop overview");
        let snapshot = ledger_snapshot_from_overview(Ok(overview), login, Some(service));
        assert_eq!(
            snapshot.usage,
            scoped_usage(ledger, range, now, source),
            "usage mismatch for {range:?}/{source:?}"
        );
        assert_eq!(
            snapshot.scope,
            read_scoped_requests(ledger, range, None, 0, "", None, now, source).summary,
            "scope mismatch for {range:?}/{source:?}"
        );
        let catalog = clean_catalog();
        let probe = clean_probe();
        let expected = read_issue_sources(ledger, now, login, Some(service))
            .summarize(&ModelIssues::new(Some(&catalog), Some(&probe)));
        let actual = snapshot
            .issues
            .summarize(&ModelIssues::new(Some(&catalog), Some(&probe)));
        assert_eq!(actual, expected, "issues mismatch for {range:?}/{source:?}");
        (snapshot, actual)
    }

    #[test]
    fn ledger_snapshot_matches_legacy_reads_across_calendars_sources_and_today() {
        let temp = tempfile::tempdir().expect("temp dir");
        let ledger = temp.path().join("usage.jsonl");
        let mut unknown = ledger_row(
            "2026-11-20T09:35:00+08:00",
            "ok",
            "unknown-model",
            Some("context_probe"),
            10,
            (10, 2),
        );
        unknown["status"] = Value::Null;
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
                "2026-11-19T23:40:00+08:00",
                "upstream_unavailable",
                "yesterday-failed",
                Some("daily"),
                2,
                (10, 0),
            ),
            ledger_row(
                "2026-11-20T09:00:00+08:00",
                "ok",
                "daily-model",
                Some("daily"),
                3,
                (50, 10),
            ),
            ledger_row(
                "2026-11-20T09:05:00+08:00",
                "ok",
                "speed-model",
                Some("speed_test"),
                4,
                (30, 15),
            ),
            ledger_row(
                "2026-11-20T09:10:00+08:00",
                "ok",
                "probe-model",
                Some("context_probe"),
                5,
                (20, 5),
            ),
            ledger_row(
                "2026-11-20T09:15:00+08:00",
                "ok",
                "legacy-model",
                None,
                6,
                (10, 5),
            ),
            ledger_row(
                "2026-11-20T09:20:00+08:00",
                "upstream_unavailable",
                "failed-daily",
                Some("daily"),
                7,
                (40, 0),
            ),
            ledger_row(
                "2026-11-20T09:20:01+08:00",
                "upstream_transient_retried",
                "failed-daily",
                Some("daily"),
                7,
                (10, 5),
            ),
            ledger_row(
                "2026-11-20T09:25:00+08:00",
                "upstream_missing_finish_reason",
                "failed-test",
                Some("speed_test"),
                8,
                (20, 0),
            ),
            ledger_row(
                "2026-11-20T09:30:00+08:00",
                "client_disconnected",
                "disconnect-model",
                Some("daily"),
                9,
                (10, 0),
            ),
            unknown,
            ledger_row(
                "2026-11-20T09:40:00+08:00",
                "cancelled",
                "cancel-model",
                Some("daily"),
                11,
                (5, 0),
            ),
        ];
        write_rows(&ledger, &rows);
        let now = sample_time();
        let login = login_ok();
        let service = running_service();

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
                let (snapshot, issues) =
                    assert_snapshot_matches_legacy(&ledger, range, now, source, &login, &service);
                if range == Range::Yesterday && source == RequestSource::Daily {
                    assert_eq!(snapshot.scope.request_total, "2");
                    assert_eq!(snapshot.scope.token_total, "130");
                    assert_eq!(snapshot.scope.request_failed_count, Some(1));
                    assert_eq!(issues.failure_count, Some(1));
                    assert_eq!(issues.rows.len(), 3);
                    assert_eq!(issues.rows[0].title, "请求失败");
                    assert_eq!(issues.rows[0].count, "1 次");
                    assert!(
                        issues.rows[0]
                            .detail
                            .contains("另有 1 条结果未确认，未计入失败"),
                        "{:?}",
                        issues.rows[0].detail
                    );
                    assert_eq!(issues.rows[1].title, "截断");
                    assert_eq!(issues.rows[2].title, "客户端断开");
                }
                if range == Range::Today && source == RequestSource::Test {
                    assert_eq!(snapshot.scope.request_total, "4");
                    assert_eq!(snapshot.scope.token_total, "102");
                    assert_eq!(snapshot.scope.request_failed, "≥ 1");
                    assert_eq!(issues.failure_count, Some(1));
                    assert!(issues.rows.iter().any(|row| row.title == "请求失败"));
                }
                if range == Range::Today && source == RequestSource::All {
                    assert_eq!(snapshot.scope.request_total, "9");
                    assert_eq!(snapshot.scope.request_failed, "≥ 2");
                    assert_ne!(snapshot.scope.speed, "—");
                    assert!(snapshot
                        .scope
                        .shares
                        .iter()
                        .any(|(model, _)| model == "speed-model"));
                    assert!(snapshot
                        .scope
                        .shares
                        .iter()
                        .any(|(model, _)| model == "failed-daily"));
                    assert!(snapshot
                        .usage
                        .by_model
                        .iter()
                        .flatten()
                        .any(|model| model.model == "speed-model"));
                    assert_eq!(issues.failure_count, Some(1));
                }
            }
        }
    }

    #[test]
    fn ledger_snapshot_preserves_missing_corrupt_and_unavailable_semantics() {
        let temp = tempfile::tempdir().expect("temp dir");
        let now = sample_time();
        let login = login_ok();
        let service = running_service();

        let missing = temp.path().join("missing.jsonl");
        let (snapshot, issues) = assert_snapshot_matches_legacy(
            &missing,
            Range::Today,
            now,
            RequestSource::All,
            &login,
            &service,
        );
        assert_eq!(snapshot.usage.coverage, Coverage::Empty);
        assert_eq!(snapshot.usage.token_total, "—");
        assert!(
            snapshot.usage.message.contains("尚未生成"),
            "{}",
            snapshot.usage.message
        );
        assert_eq!(issues.failure_count, Some(0));
        assert!(issues.rows.is_empty(), "{:?}", issues.rows);

        let corrupt = temp.path().join("corrupt.jsonl");
        let mut unknown = ledger_row(
            "2026-11-20T09:30:00+08:00",
            "ok",
            "unknown-model",
            Some("daily"),
            3,
            (10, 2),
        );
        unknown["status"] = Value::Null;
        let rows = [
            ledger_row(
                "2026-11-20T09:00:00+08:00",
                "upstream_unavailable",
                "failed-model",
                Some("daily"),
                1,
                (20, 0),
            ),
            ledger_row(
                "2026-11-20T09:10:00+08:00",
                "upstream_missing_finish_reason",
                "truncated-model",
                Some("daily"),
                2,
                (20, 0),
            ),
            unknown,
        ];
        let mut content = rows
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        content.push_str("{bad JSON\n");
        std::fs::write(&corrupt, content).expect("corrupt ledger");
        let (snapshot, issues) = assert_snapshot_matches_legacy(
            &corrupt,
            Range::Today,
            now,
            RequestSource::All,
            &login,
            &service,
        );
        assert_eq!(snapshot.usage.coverage, Coverage::Partial);
        assert!(
            snapshot.usage.token_total.starts_with('≥'),
            "{}",
            snapshot.usage.token_total
        );
        assert!(
            snapshot.usage.message.contains("坏行"),
            "{}",
            snapshot.usage.message
        );
        assert_eq!(issues.failure_count, Some(1));
        let failed = issues
            .rows
            .iter()
            .find(|row| row.title == "请求失败")
            .expect("failed request row");
        assert_eq!(failed.count, "1 次");
        assert!(
            failed
                .detail
                .contains("账本部分不可读：账本有坏行/坏记录，可解析部分照常保留"),
            "{:?}",
            failed.detail
        );
        assert!(
            failed.detail.contains("另有 1 条结果未确认，未计入失败"),
            "{:?}",
            failed.detail
        );
        let truncated = issues
            .rows
            .iter()
            .find(|row| row.title == "截断")
            .expect("truncated request row");
        assert_eq!(truncated.count, "1 次");
        assert!(
            truncated.detail.contains("账本部分不可读"),
            "{:?}",
            truncated.detail
        );

        let unavailable = temp.path().join("unavailable.jsonl");
        std::fs::create_dir(&unavailable).expect("unavailable path");
        let (snapshot, issues) = assert_snapshot_matches_legacy(
            &unavailable,
            Range::Today,
            now,
            RequestSource::All,
            &login,
            &service,
        );
        assert_eq!(snapshot.usage.coverage, Coverage::Unavailable);
        assert_eq!(snapshot.usage.token_total, "—");
        assert_eq!(issues.failure_count, None);
        let failed = issues
            .rows
            .iter()
            .find(|row| row.title == "请求结果读取失败")
            .expect("request read failure row");
        assert_eq!(failed.count, "不可用");
        assert!(
            failed
                .detail
                .contains("账本读取失败或结构损坏：旧缓存不是本次读数"),
            "{:?}",
            failed.detail
        );

        let snapshot = ledger_snapshot_from_overview(
            Err(um_console::local_um::UmQueryError(
                "synthetic overview failure".to_string(),
            )),
            &login,
            Some(&service),
        );
        assert_eq!(snapshot.usage, usage_failure("synthetic overview failure"));
        assert_eq!(snapshot.scope, RequestSummary::default());
        assert_eq!(snapshot.scope.request_total, "—");
        assert_eq!(snapshot.scope.request_failed_count, None);
        let issues = snapshot.issues.summarize(&ModelIssues::new(
            Some(&clean_catalog()),
            Some(&clean_probe()),
        ));
        assert_eq!(issues.failure_count, None);
        let failed = issues
            .rows
            .iter()
            .find(|row| row.title == "请求结果读取失败")
            .expect("overview error row");
        assert!(
            failed
                .detail
                .contains("读取失败：synthetic overview failure"),
            "{:?}",
            failed.detail
        );
    }

    #[test]
    fn old_maintenance_results_keep_newer_pending_success_and_failure() {
        for newer in [
            None,
            Some(Ok("新操作完成".to_string())),
            Some(Err("新操作失败".to_string())),
        ] {
            let mut status = MaintenanceStatus::default();
            let stale = status.begin(Action::Verify);
            let latest = status.begin(Action::Login);
            if let Some(outcome) = newer {
                status.finish(latest, action_result(Action::Login, outcome).status);
            }
            let expected = status.message.clone();
            status.finish(stale, "旧操作的结果".into());
            assert_eq!(status.message, expected);
        }
    }

    #[test]
    fn only_substantive_snapshot_changes_invalidate_a_read() {
        let running = status(crate::gateway::GatewayState::Running {
            ownership: crate::gateway::Ownership::Managed,
        });
        let current = ReadSnapshot {
            source: RequestSource::All,
            range: Range::Today,
            service_epoch: 7,
            status_revision: 11,
            base_url: "http://127.0.0.1:7999".to_string(),
            gateway_status: running,
        };
        let same = ReadSnapshot {
            source: RequestSource::All,
            range: Range::Today,
            service_epoch: 7,
            status_revision: 11,
            base_url: "http://127.0.0.1:7999".to_string(),
            gateway_status: status(crate::gateway::GatewayState::Running {
                ownership: crate::gateway::Ownership::Managed,
            }),
        };
        assert_eq!(current, same);

        let mut changed = current.clone();
        changed.service_epoch = 8;
        assert_ne!(changed, current);

        let mut changed = current.clone();
        changed.status_revision = 12;
        assert_ne!(changed, current);

        let mut changed = current.clone();
        changed.source = RequestSource::Daily;
        assert_ne!(changed, current);

        let mut changed = current.clone();
        changed.range = Range::Week;
        assert_ne!(changed, current);

        let mut changed = current.clone();
        changed.base_url = "http://127.0.0.1:7996".to_string();
        assert_ne!(changed, current);

        let mut changed = current.clone();
        changed.gateway_status = status(crate::gateway::GatewayState::Stopped);
        assert_ne!(changed, current);
    }
}

fn pulse_metric(
    window: &mut Window,
    id: &'static str,
    label: &'static str,
    value: String,
    highlight_color: gpui_kit::Hsla,
    mono: SharedString,
    cx: &mut App,
) -> impl IntoElement {
    let changed = crate::app::theme::highlight(id.into(), &value, window, cx);
    let muted_val = matches!(value.as_str(), "未知" | "暂无");
    v_flex()
        .id(id)
        .test_support()
        .aria_label(value.clone())
        .flex_1()
        .min_w(px(140.))
        .gap(px(4.))
        .rounded_md()
        .when(changed, |cell| cell.bg(highlight_color.opacity(0.09)))
        .px(px(8.))
        .py(px(4.))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .font_family(mono)
                .text_size(px(if muted_val { 15. } else { 19. }))
                .font_semibold()
                .text_color(if muted_val {
                    cx.theme().muted_foreground
                } else {
                    cx.theme().foreground
                })
                .child(value),
        )
}

fn restart_controls(state: &RestartState, cx: &mut Context<OverviewPage>) -> AnyElement {
    match state {
        RestartState::Idle => div()
            .id("overview-restart-gateway")
            .test_support()
            .aria_label("重启网关")
            .child(
                Button::new("overview-restart-gateway-button")
                    .danger()
                    .compact()
                    .label("重启网关")
                    .on_click(cx.listener(|this, _, window, cx| this.restart_gateway(window, cx))),
            )
            .into_any_element(),
        RestartState::Confirming { remaining } => v_flex()
            .id("overview-restart-confirm")
            .test_support()
            .aria_label("确认重启")
            .gap_1()
            .child(
                div()
                    .id("overview-restart-countdown")
                    .test_support()
                    .aria_label(format!("{remaining} 秒内再次点击确认"))
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(format!("{remaining} 秒内再次点击确认")),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("overview-restart-confirm-button")
                            .danger()
                            .compact()
                            .label("确认重启")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.restart_gateway(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("overview-restart-cancel-button")
                            .ghost()
                            .compact()
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_restart(cx))),
                    ),
            )
            .into_any_element(),
        RestartState::Restarting => div()
            .id("overview-restart-status")
            .test_support()
            .aria_label("正在重启…")
            .text_sm()
            .text_color(cx.theme().warning)
            .child("正在重启…")
            .into_any_element(),
        RestartState::Failed(reason) => v_flex()
            .gap_1()
            .child(
                div()
                    .id("overview-restart-failed")
                    .test_support()
                    .aria_label(format!("重启失败：{reason}"))
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(format!("重启失败：{reason}")),
            )
            .child(
                div()
                    .id("overview-restart-gateway")
                    .test_support()
                    .aria_label("重启网关")
                    .child(
                        Button::new("overview-restart-gateway-button")
                            .danger()
                            .compact()
                            .label("重启网关")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.restart_gateway(window, cx)),
                            ),
                    ),
            )
            .into_any_element(),
    }
}

/// One upstream-fault row's entry into the request diagnostics page. The
/// diagnostics preset is the same failed/today filter the fault evidence implies.
fn fault_diagnose_button(id: String, cx: &mut Context<OverviewPage>) -> impl IntoElement {
    div()
        .id(id.clone())
        .test_support()
        .aria_label("查看诊断")
        .child(
            Button::new(format!("{id}-button"))
                .compact()
                .label("查看诊断")
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(PageEvent::OpenRequests(RequestPreset {
                        result: RequestResult::Failed,
                        range: TimeRange::Today,
                    }));
                })),
        )
}

fn issue_row(
    index: usize,
    row: &crate::recent_issues::IssueRow,
    cx: &mut Context<OverviewPage>,
) -> AnyElement {
    let mut card = v_flex()
        .id(format!("overview-issue-row-{index}"))
        .test_support()
        .aria_label(row.title.clone())
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .p_2()
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    StatusDot::new(
                        format!("overview-issue-dot-{index}"),
                        StatusTone::from(row.tone),
                    )
                    .label(row.title.clone()),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_sm()
                        .child(row.count.clone()),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(row.detail.clone()),
        );
    if let Some(evidence) = row.evidence {
        card = card.child(
            div()
                .id(format!("overview-issue-evidence-{index}"))
                .test_support()
                .aria_label("查看证据")
                .child(
                    Button::new(format!("overview-issue-evidence-{index}-button"))
                        .compact()
                        .label("查看证据")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(PageEvent::OpenRequests(RequestPreset {
                                result: evidence.result,
                                range: evidence.window,
                            }));
                        })),
                ),
        );
    } else if let Some(login) = row.login.clone() {
        card = card.child(
            Button::new("overview-issue-login")
                .compact()
                .label("查看登录记录")
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(PageEvent::OpenLogin(login.clone()));
                })),
        );
    } else if !row.evidence_note.is_empty() {
        card = card.child(
            div()
                .id(format!("overview-issue-evidence-note-{index}"))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(row.evidence_note.clone()),
        );
    }
    card.into_any_element()
}

impl Render for OverviewPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 侧栏可以拖动和反向展开，工具栏应按本帧的实际剩余宽度排版。
        let page = cx.entity().clone();
        v_flex()
            .id("page-overview")
            .test_support()
            .aria_label("总览")
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "escape" | "esc") && this.pinned.is_some()
                {
                    this.pinned = None;
                    this.hovered = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(gpui_kit::container_query(move |size, window, cx| {
                page.update(cx, |page, cx| {
                    page.render_in(size.width, window, cx).into_any_element()
                })
            }))
    }
}

impl OverviewPage {
    fn render_in(
        &mut self,
        width: gpui_kit::Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let narrow = window.viewport_size().width < crate::app::theme::metric(cx, 800., 800.);
        let loading = !self.loaded_once;
        let credentials = self
            .services
            .credentials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let gateway_confirmed = self
            .services
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .confirms_running_at(&self.services.base_url());
        let (gateway_value, gateway_detail, gateway_tone) = match &self.overview {
            Some(overview) => (
                overview.gateway.value.clone(),
                overview.gateway.detail.clone(),
                overview.gateway.tone,
            ),
            None => (String::new(), String::new(), Tone::Neutral),
        };

        let auth_card = match &self.overview {
            Some(overview) => {
                let mut value = overview.auth.value.clone();
                if gateway_confirmed
                    && matches!(credentials, LoadOutcome::Missing)
                    && value == "未知"
                {
                    value = "尚未登录".to_string();
                }
                (value, overview.auth.detail.clone(), overview.auth.tone)
            }
            None => (
                "未知".to_string(),
                "尚未读取认证状态".to_string(),
                Tone::Warn,
            ),
        };

        let (upstream_value, upstream_detail, upstream_tone) = match &self.overview {
            Some(overview) => (
                overview.upstream.value.clone(),
                overview.upstream.detail.clone(),
                overview.upstream.tone,
            ),
            None => (String::new(), String::new(), Tone::Neutral),
        };

        let show_configure = matches!(credentials, LoadOutcome::Missing)
            && (self.overview.is_none() || auth_card.0 == "尚未登录");

        let refresh_failure = self
            .overview
            .as_ref()
            .map(status_line)
            .unwrap_or_else(|| "正在读取本机网关状态…".to_string());
        let refresh_failed = self
            .overview
            .as_ref()
            .is_some_and(|overview| !overview.failures.is_empty());

        let activity = |key: &str| health_field(self.health.as_ref(), &["activity", key]);
        let pulse_inflight = activity("in_flight")
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "未知".into());
        let queue = activity("queued")
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "暂无".into());
        let pulse_first_token = activity("first_token_ms")
            .and_then(Value::as_u64)
            .map(|n| format!("{n} ms"))
            .unwrap_or_else(|| "暂无".into());
        let pulse_speed = activity("output_per_second")
            .and_then(Value::as_f64)
            .map(|n| format!("{n:.1} Token/秒"))
            .unwrap_or_else(|| "暂无".into());
        let recovery_state =
            health_field(self.health.as_ref(), &["recovery", "state"]).and_then(Value::as_str);
        let recovery = recovery_label(recovery_state);
        let rounds =
            health_field(self.health.as_ref(), &["watch", "rounds"]).and_then(Value::as_u64);
        let watch = rounds
            .map(|rounds| format!("{rounds} 轮"))
            .unwrap_or_else(|| "暂无".to_string());
        let auth_state = health_field(self.health.as_ref(), &["authentication", "state"])
            .and_then(Value::as_str);
        let pulse_auth = auth_label(auth_state);

        let usage_buckets = self
            .usage
            .as_ref()
            .map(|usage| usage.buckets.clone())
            .unwrap_or_default();
        let pinned_readout = self.pinned.and_then(|index| {
            usage_buckets
                .get(index)
                .filter(|bucket| usage_chart::has_sample(bucket, self.metric))
                .map(|bucket| usage_chart::readout(bucket, self.metric, true))
        });
        let chart_readout = self
            .hovered
            .filter(|index| Some(*index) != self.pinned || pinned_readout.is_none())
            .and_then(|index| usage_buckets.get(index))
            .map(|bucket| usage_chart::bucket_label(bucket, self.metric, false))
            .or_else(|| {
                pinned_readout
                    .is_none()
                    .then(|| usage_chart::placeholder(self.metric))
            });

        let issues = self
            .issues
            .as_ref()
            .map(|i| i.summarize(&self.model_issues));
        let faults = self.faults.as_ref();

        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;

        let header_actions = self.toolbar(width, cx);

        let restart_action = if gateway_tone == Tone::Bad {
            Some(restart_controls(&self.restart, cx))
        } else {
            None
        };

        let c_tokens = cx.theme().chart_1;
        let c_speed = cx.theme().chart_3;
        let c_ttft = cx.theme().chart_4;

        let chart_controls = self.chart_controls(cx);
        let models = self
            .projection
            .get_or_insert_with(|| {
                std::rc::Rc::new(usage_chart::Projection::new(
                    self.usage
                        .as_ref()
                        .map(|v| v.by_model.as_slice())
                        .unwrap_or_default(),
                    self.metric,
                    &self.hidden_models,
                    self.expand_models,
                ))
            })
            .clone();
        let chart = UsageChart::new(
            "overview-chart",
            usage_buckets,
            models.clone(),
            self.metric,
            self.mode,
            self.pinned,
            self.hovered,
            self.chart_focus.clone(),
        )
        .spotlight(self.spotlight)
        .on_hover(
            cx.listener(|this, &(index, inside): &(usize, bool), _, cx| {
                // A previous interval can receive its leave after the new interval's enter.
                if inside || this.hovered == Some(index) {
                    this.hovered = inside.then_some(index);
                    cx.notify();
                }
            }),
        )
        .on_select(cx.listener(|this, index: &usize, _, cx| {
            let valid = this
                .usage
                .as_ref()
                .and_then(|usage| usage.buckets.get(*index))
                .is_some_and(|bucket| usage_chart::has_sample(bucket, this.metric));
            if !valid {
                return;
            }
            this.pinned = (this.pinned != Some(*index)).then_some(*index);
            this.hovered = Some(*index);
            cx.notify();
        }))
        .on_key(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            let Some(usage) = &this.usage else {
                return;
            };
            if usage.buckets.is_empty() {
                return;
            }
            let direction = match event.keystroke.key.as_str() {
                "escape" | "esc" => {
                    if this.pinned.is_some() || this.hovered.is_some() {
                        this.pinned = None;
                        this.hovered = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
                "left" | "arrowleft" => SampleDirection::Previous,
                "right" | "arrowright" => SampleDirection::Next,
                _ => return,
            };
            let next = usage_chart::adjacent_sample_index(
                &usage.buckets,
                this.metric,
                this.pinned,
                direction,
            );
            if let Some(next) = next {
                this.pinned = Some(next);
                this.hovered = Some(next);
                cx.stop_propagation();
                cx.notify();
            }
        }));

        let usage_message = self
            .usage
            .as_ref()
            .filter(|usage| usage.coverage == Coverage::Unavailable)
            .map(|usage| usage.message.clone());

        // A wrapped toolbar can occupy the entire page at high zoom. In a narrow or
        // short window keep it in the same scroll region as the status cards.
        let header = PageHeader::new("page-overview-header", "总览").actions(header_actions);
        let (fixed, inline) = if narrow
            || window.viewport_size().height < crate::app::theme::metric(cx, 460., 460.)
        {
            (None, Some(div().flex_shrink_0().w_full().child(header)))
        } else {
            (Some(div().px_5().pt_4().pb_2().child(header)), None)
        };
        v_flex()
            .size_full()
            .min_w_0()
            .min_h_0()
            .children(fixed)
            .child(
                gpui_kit::component::v_flex().relative().w_full().min_h_0().min_w_0().flex_1()
                .child(
                    div()
                        .id("page-overview-scroll")
                        .test_support()
                        .relative()
                        .size_full()
                        .min_h_0()
                        .w_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.page_scroll)
                        .px_5()
                        .pb_5()
                        .pt_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(inline)
                        .child(
                            div()
                                .id("overview-status-cards")
                                .flex()
                                .items_stretch()
                                .gap_2()
                                .when(narrow, |this| this.flex_col())
                                .when(!narrow, |this| this.flex_row())
                                .child(
                                    StatusCard::new(
                                        "overview-status-gateway",
                                        "服务状态",
                                        StatusTone::from(gateway_tone),
                                    )
                                    .value(gateway_value)
                                    .detail(gateway_detail)
                                    .loading(loading)
                                    .when_some(restart_action, |this, action| this.actions(action)),
                                )
                                .child(
                                    StatusCard::new(
                                        "overview-status-auth",
                                        "上游认证状态",
                                        StatusTone::from(auth_card.2),
                                    )
                                    .dot_id("overview-login-dot")
                                    .value(auth_card.0)
                                    .detail(auth_card.1)
                                    .loading(loading)
                                    .when(show_configure, |this| {
                                        this.actions(
                                            div()
                                                .id("overview-configure-account")
                                                .test_support()
                                                .aria_label("配置账号")
                                                .child(
                                                    Button::new("overview-configure-account-button")
                                                        .primary()
                                                        .label("配置账号")
                                                        .on_click(cx.listener(|_, _, _, cx| {
                                                            cx.emit(PageEvent::ConfigureAccount);
                                                        })),
                                                ),
                                        )
                                    }),
                                )
                                .child(
                                    StatusCard::new(
                                        "overview-status-upstream",
                                        "上游可用性",
                                        StatusTone::from(upstream_tone),
                                    )
                                    .value(upstream_value)
                                    .detail(upstream_detail)
                                    .loading(loading),
                                ),
                        )
                        .child(
                            SectionCard::new("overview-pulse-card", "实时状态")
                                .header_right(crate::app::components::info_button(
                                    "overview-pulse-help",
                                    "实时状态说明",
                                    "并发和排队显示当前请求数。首字耗时从请求开始算到首个输出，整次平均输出速度包含首字等待。",
                                ))
                                .when(loading, |this| {
                                    this.child(
                                        div()
                                            .id("overview-pulse-skeleton")
                                            .test_support()
                                            .aria_label("正在读取…")
                                            .text_sm()
                                            .text_color(muted)
                                            .child("正在读取实时状态…"),
                                    )
                                })
                                .when(!loading, |this| {
                                    this.child(
                                        v_flex()
                                            .w_full()
                                            .gap_2()
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .gap_2()
                                                    .flex_wrap()
                                                    .child(pulse_metric(
                                                        window,
                                                        "overview-pulse-inflight",
                                                        "在途并发",
                                                        pulse_inflight,
                                                        c_tokens,
                                                        mono.clone(),
                                                        cx,
                                                    ))
                                                    .child(pulse_metric(
                                                        window,
                                                        "overview-pulse-first-token",
                                                        "最近首字耗时",
                                                        pulse_first_token,
                                                        c_ttft,
                                                        mono.clone(),
                                                        cx,
                                                    ))
                                                    .child(pulse_metric(
                                                        window,
                                                        "overview-pulse-speed",
                                                        "整次平均输出速率",
                                                        pulse_speed,
                                                        c_speed,
                                                        mono.clone(),
                                                        cx,
                                                    ))
                                                    .child(pulse_metric(
                                                        window,
                                                        "overview-pulse-queue",
                                                        "排队等待",
                                                        queue,
                                                        muted,
                                                        mono.clone(),
                                                        cx,
                                                    )),
                                            )
                                            .when(
                                                !matches!(
                                                    recovery_state,
                                                    None | Some("idle" | "restored")
                                                ),
                                                |v| {
                                                    v.child(
                                                        h_flex()
                                                    .w_full().flex_wrap().gap_2()
                                                    .rounded_md().px_2().py_1()
                                                    .bg(cx.theme().warning.opacity(0.08))
                                                    .text_xs()
                                                    .child(div().id("overview-pulse-recovery").test_support()
                                                        .aria_label(recovery.clone()).font_medium()
                                                        .text_color(cx.theme().warning).child(recovery))
                                                    .child(div().text_color(muted).child(format!("认证：{pulse_auth}")))
                                                    .child(div().id("overview-pulse-watch").test_support()
                                                        .aria_label(watch.clone()).text_color(muted)
                                                        .child(format!("已完成检查 {watch}"))),
                                                    )
                                                },
                                            ),
                                    )
                                })
                                .when(refresh_failed, |this| {
                                    let full_failure = refresh_failure.clone();
                                    let summary =
                                        if crate::overview::is_connection_refused(&refresh_failure)
                                        {
                                            "网关连接中断，实时指标暂不可用".to_string()
                                        } else {
                                            refresh_failure
                                        };
                                    this.child(
                                        div()
                                            .id("overview-refresh-status")
                                            .test_support()
                                            .aria_label(full_failure.clone())
                                            .text_sm()
                                            .text_color(cx.theme().danger)
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .tooltip(move |w, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    full_failure.clone(),
                                                )
                                                .build(w, cx)
                                            })
                                            .child(summary),
                                    )
                                }),
                        )
                        .child(
                            SectionCard::new("overview-usage-card", "用量趋势")
                                .header_right(chart_controls)
                                .child(self.usage_filters(cx))
                                .when(loading, |this| {
                                    this.child(
                                        div()
                                            .id("overview-chart-skeleton")
                                            .test_support()
                                            .aria_label("正在读取…")
                                            .text_sm()
                                            .text_color(muted)
                                            .child("正在读取用量…"),
                                    )
                                })
                                .when(!loading, |this| {
                                    let readings = h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .flex_wrap()
                                        .when_some(pinned_readout, |this, pinned| {
                                            this.child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .id("overview-chart-pinned")
                                                            .test_support()
                                                            .aria_label(pinned.clone())
                                                            .font_family(mono.clone())
                                                            .text_xs()
                                                            .text_color(cx.theme().foreground)
                                                            .child(pinned),
                                                    )
                                                    .child(
                                                        Button::new("usage-unpin")
                                                            .compact()
                                                            .ghost()
                                                            .label("取消固定")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.pinned = None;
                                                                    this.hovered = None;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    ),
                                            )
                                        })
                                        .when_some(chart_readout, |this, chart_readout| {
                                            this.child(
                                                div()
                                                    .id("overview-chart-readout")
                                                    .test_support()
                                                    .aria_label(chart_readout.clone())
                                                    .font_family(mono.clone())
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(chart_readout),
                                            )
                                        });
                                    this.child(v_flex().gap_2().min_w_0().w_full()
                                        .child(chart)
                                        .child(readings)
                                        .children(self.pinned_models(&models,cx))
                                        .child(self.model_legend(&models,cx)))
                                })
                                .when_some(usage_message, |this, message| {
                                    this.child(
                                        div()
                                            .id("overview-usage-message")
                                            .test_support()
                                            .aria_label(message.clone())
                                            .text_sm()
                                            .text_color(cx.theme().warning)
                                            .child(message),
                                    )
                                }),
                        )
                        .child(self.scope_panel(narrow, cx))
                        .child(
                            SectionCard::new("overview-issues-card", "近期问题")
                                .when(loading, |this| {
                                    this.child(
                                        div()
                                            .id("overview-issues-skeleton")
                                            .test_support()
                                            .aria_label("正在读取…")
                                            .text_sm()
                                            .text_color(muted)
                                            .child("正在读取近期问题…"),
                                    )
                                })
                                .when(!loading, |this| {
                                    let mut card = this;
                                    if let Some(issues) = issues {
                                        card = card
                                            .child(
                                                div()
                                                    .id("overview-issues-status")
                                                    .test_support()
                                                    .aria_label(issues.status.clone())
                                                    .text_sm()
                                                    .text_color(crate::app::theme::tone_color(
                                                        issues.tone,
                                                        cx.theme(),
                                                    ))
                                                    .child(issues.status.clone()),
                                            )
                                            .children(
                                                issues
                                                    .rows
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(index, row)| issue_row(index, row, cx)),
                                            );
                                    }
                                    card
                                }),
                        )
                        .child(
                            SectionCard::new("overview-faults-card", "上游故障")
                                .when(loading, |this| {
                                    this.child(
                                        div()
                                            .id("overview-faults-skeleton")
                                            .test_support()
                                            .aria_label("正在读取…")
                                            .text_sm()
                                            .text_color(muted)
                                            .child("正在读取上游故障记录…"),
                                    )
                                })
                                .when_some(faults, |this, faults| {
                                    this.child(
                                        div()
                                            .id("overview-fault-status")
                                            .test_support()
                                            .aria_label(faults.status.clone())
                                            .text_sm()
                                            .text_color(crate::app::theme::tone_color(
                                                faults.tone,
                                                cx.theme(),
                                            ))
                                            .child(faults.status.clone()),
                                    )
                                    .child(
                                        div()
                                            .id("overview-fault-check")
                                            .test_support()
                                            .aria_label(faults.check.clone())
                                            .text_xs()
                                            .text_color(muted)
                                            .child(faults.check.clone()),
                                    )
                                    .when_some(faults.active.clone(), |this, active| {
                                        this.child(
                                            v_flex()
                                                .id("overview-fault-active")
                                                .test_support()
                                                .aria_label(active.title.clone())
                                                .gap_1()
                                                .child(div().font_semibold().child(active.title))
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(muted)
                                                        .child(active.detail),
                                                )
                                                .child(fault_diagnose_button(
                                                    "overview-fault-active-diagnose".to_string(),
                                                    cx,
                                                )),
                                        )
                                    })
                                    .children(
                                        faults.history.iter().enumerate().map(|(index, row)| {
                                            v_flex()
                                                .id(format!("overview-fault-row-{index}"))
                                                .test_support()
                                                .aria_label(row.title.clone())
                                                .gap_1()
                                                .child(div().font_semibold().child(row.title.clone()))
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(muted)
                                                        .child(row.detail.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted)
                                                        .child(row.evidence.clone()),
                                                )
                                                .child(fault_diagnose_button(
                                                    format!("overview-fault-diagnose-{index}"),
                                                    cx,
                                                ))
                                        }),
                                    )
                                }),
                        ),
                )
                .child(crate::app::components::scroll_rail("page-overview-scroll-rail", &self.page_scroll)),
            )
    }
}
