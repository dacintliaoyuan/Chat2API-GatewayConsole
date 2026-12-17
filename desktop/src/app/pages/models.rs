//! The model catalog page (#173): the authoritative UM catalog, the measured
//! context lower bound and the explicit batch context probe.
//!
//! Refreshing the catalog is a read-only action and never starts a probe. The probe
//! is submitted only from the explicit 「开始探测」 action after the page-local
//! selection; the page then polls the gateway snapshot until the batch is no longer
//! running. The history starts collapsed.

mod speed;

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::list::{List, ListState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, Entity, IntoElement, ParentElement, Render, Styled, Task, Window};
use serde_json::Value;

use crate::app::components::model_table::{
    table_header, Column, ModelTableDelegate, ModelTableEntry,
};
use crate::app::components::page_header::PageHeader;
use crate::app::components::picker::picker;
use crate::app::components::probe_panel::ProbePanel;
use crate::app::components::refresh_button;
use crate::app::services::Services;
use crate::clipboard;
use crate::models::{
    catalog_failure, clear_probe_selection, parse_probe_snapshot, probe_failure, refresh_catalog,
    select_all_probes, toggle_probe_model, CatalogReader, CatalogView, HttpCatalogReader,
    HttpProbeClient, ProbeClient, ProbeRow, ProbeView,
};
use crate::overview::Tone;

/// The two read seams the page uses. The real HTTP clients are the default; the
/// window tests inject fakes.
#[derive(Clone)]
pub struct ModelSources {
    pub catalog: Arc<dyn CatalogReader>,
    pub probe: Arc<dyn ProbeClient>,
}

impl ModelSources {
    pub fn http() -> Self {
        Self {
            catalog: Arc::new(HttpCatalogReader::new()),
            probe: Arc::new(HttpProbeClient::new()),
        }
    }
}

pub struct ModelsPage {
    page_scroll: gpui_kit::ScrollHandle,
    columns_scroll: gpui_kit::ScrollHandle,
    speed: speed::Speed,
    now: fn() -> i64,
    services: Arc<Services>,
    sources: ModelSources,
    catalog: Option<CatalogView>,
    probe: Option<ProbeView>,
    selection: Vec<String>,
    probe_batch: Option<Vec<String>>,
    catalog_loading: bool,
    manual_catalog_refresh: bool,
    probe_loading: bool,
    copied_model: Option<String>,
    copy_error: Option<String>,
    copied_reset: Option<Task<()>>,
    history_expanded: bool,
    sort: Option<Column>,
    descending: bool,
    started: bool,
    list_state: Option<Entity<ListState<ModelTableDelegate>>>,
}

impl ModelsPage {
    pub fn new(cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self::new_with_sources(cx, services, ModelSources::http())
    }

    pub fn new_with_sources(
        _cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: ModelSources,
    ) -> Self {
        Self::with_clock(services, sources, || chrono::Utc::now().timestamp_millis())
    }

    pub fn with_clock(services: Arc<Services>, sources: ModelSources, now: fn() -> i64) -> Self {
        Self {
            page_scroll: Default::default(),
            columns_scroll: Default::default(),
            speed: speed::Speed::load(&services.paths.instance_dir.join("model-speed.jsonl")),
            now,
            services,
            sources,
            catalog: None,
            probe: None,
            selection: Vec::new(),
            probe_batch: None,
            catalog_loading: false,
            manual_catalog_refresh: false,
            probe_loading: false,
            copied_model: None,
            copy_error: None,
            copied_reset: None,
            history_expanded: false,
            sort: None,
            descending: false,
            started: false,
            list_state: None,
        }
    }

    /// Starts the page refresh loop. `ConsoleApp` calls this once after it builds
    /// the page; tests call it explicitly before asserting.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        self.refresh_now(cx);
        self.spawn_refresh_loop(cx);
    }

    /// Reads the catalog and the probe snapshot once, without starting a probe.
    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.read_catalog(cx);
        self.read_probe_snapshot(cx);
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub(crate) fn recent_issues(&self) -> crate::recent_issues::ModelIssues {
        if !self.services.gateway_running() {
            // 网关停机时没有发起模型读取，避免把同一次停机再计为刷新失败。
            return crate::recent_issues::ModelIssues::new(None, None);
        }
        crate::recent_issues::ModelIssues::new(self.catalog.as_ref(), self.probe.as_ref())
    }

    pub(crate) fn testing(&self) -> bool {
        self.speed.running || self.probe.as_ref().is_some_and(|p| p.running)
    }

    pub(crate) fn reload_test_history(&mut self, cx: &mut Context<Self>) {
        if self.testing() {
            return;
        }
        let standard = self.speed.standard;
        self.speed =
            speed::Speed::load(&self.services.paths.instance_dir.join("model-speed.jsonl"));
        self.speed.standard = standard;
        self.sync_table(cx);
        self.read_probe_snapshot(cx);
        cx.notify();
    }

    fn spawn_refresh_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            let (seconds, enabled) = this
                .update(cx, |this, _| {
                    let seconds = this
                        .services
                        .config_snapshot()
                        .settings
                        .auto_refresh
                        .seconds();
                    if seconds > 0 {
                        (seconds as u64, true)
                    } else {
                        // 「关闭自动刷新」 keeps the loop parked; manual refresh
                        // and the probe poll loop still read on demand.
                        (30, false)
                    }
                })
                .unwrap_or((5, true));
            cx.background_executor()
                .timer(Duration::from_secs(seconds))
                .await;
            let alive = this
                .update(cx, |this, cx| {
                    if enabled && !this.services.is_paused() {
                        this.read_catalog(cx);
                        this.read_probe_snapshot(cx);
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();
    }

    fn read_catalog(&mut self, cx: &mut Context<Self>) {
        // Manual refresh and the timer use the same full read. Share an in-flight
        // request so a slower preceding result cannot overwrite a newer snapshot.
        if self.catalog_loading {
            cx.notify();
            return;
        }
        if !self.services.gateway_running() {
            self.manual_catalog_refresh = false;
            self.catalog_loading = false;
            self.catalog = Some(catalog_failure(
                "本机网关未运行，暂不读取模型目录".to_string(),
                self.catalog.as_ref(),
            ));
            self.sync_table(cx);
            cx.notify();
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.manual_catalog_refresh = false;
                self.catalog_loading = false;
                self.catalog = Some(catalog_failure(reason, self.catalog.as_ref()));
                self.sync_table(cx);
                cx.notify();
                return;
            }
        };
        let reader = Arc::clone(&self.sources.catalog);
        let base = self.services.base_url();
        let previous = self.catalog.clone();
        self.catalog_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let view = cx
                .background_spawn(async move {
                    refresh_catalog(reader.as_ref(), &base, &token, previous.as_ref())
                })
                .await;
            this.update(cx, |this, cx| {
                this.catalog = Some(view);
                this.catalog_loading = false;
                this.manual_catalog_refresh = false;
                this.prune_selection();
                this.sync_table(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn read_probe_snapshot(&mut self, cx: &mut Context<Self>) {
        if !self.services.gateway_running() {
            self.probe_loading = false;
            self.probe = Some(probe_failure(
                "本机网关未运行，暂不读取上下文探测".to_string(),
                self.probe.as_ref(),
            ));
            self.sync_table(cx);
            cx.notify();
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.probe_loading = false;
                self.probe = Some(probe_failure(reason, self.probe.as_ref()));
                self.sync_table(cx);
                cx.notify();
                return;
            }
        };
        let client = Arc::clone(&self.sources.probe);
        let base = self.services.base_url();
        let batch = self.probe_batch.clone();
        let catalog = self.catalog.clone();
        let previous = self.probe.clone();
        self.probe_loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.read_probes(&base, &token) })
                .await;
            this.update(cx, |this, cx| {
                let next = match result {
                    Ok(payload) => {
                        parse_probe_snapshot(&payload, batch.as_deref(), catalog.as_ref())
                            .unwrap_or_else(|reason| probe_failure(reason, previous.as_ref()))
                    }
                    Err(reason) => probe_failure(reason, previous.as_ref()),
                };
                this.probe = Some(next);
                this.probe_loading = false;
                this.prune_selection();
                this.sync_table(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_probe(&mut self, cx: &mut Context<Self>) {
        if self.speed.running || self.probe.as_ref().is_some_and(|p| p.running) {
            return;
        }
        self.speed.status.clear();
        if self.selection.is_empty() {
            self.set_probe_status("请先勾选要探测的模型".to_string(), Tone::Warn);
            cx.notify();
            return;
        }
        if !self.services.gateway_running() {
            self.set_probe_status("本机网关未运行，无法发起上下文探测".to_string(), Tone::Bad);
            cx.notify();
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.set_probe_status(format!("控制令牌不可用：{reason}"), Tone::Bad);
                cx.notify();
                return;
            }
        };
        let selection = self.selection.clone();
        let batch = selection.clone();
        let client = Arc::clone(&self.sources.probe);
        let base = self.services.base_url();
        self.probe_batch = Some(batch.clone());
        self.ensure_probe_view();
        if let Some(probe) = &mut self.probe {
            probe.status = format!("正在提交上下文探测：{} 个模型", selection.len());
            probe.tone = Tone::Neutral;
            probe.running = true;
            probe.stop_requested = false;
            probe.progress = format!("已完成 0/{} · 排队 {}", selection.len(), selection.len());
        }
        self.sync_table(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let start = {
                let client = Arc::clone(&client);
                let base = base.clone();
                let token = token.clone();
                let batch = batch.clone();
                cx.background_spawn(async move { client.start_probes(&base, &token, &batch) })
                    .await
            };
            let started = this
                .update(cx, |this, cx| match start {
                    Ok(payload) => {
                        let queued = payload
                            .get("queued")
                            .and_then(Value::as_u64)
                            .unwrap_or(batch.len() as u64);
                        if let Some(probe) = &mut this.probe {
                            probe.status = format!("已提交上下文探测：{queued} 个模型按顺序执行");
                            probe.tone = Tone::Neutral;
                            probe.running = true;
                            probe.stop_requested = false;
                            probe.progress = format!("已完成 0/{} · 排队 {queued}", batch.len());
                        }
                        this.sync_table(cx);
                        cx.notify();
                        true
                    }
                    Err(reason) => {
                        let mut view = probe_view_with_status(
                            format!("上下文探测启动失败：{reason}"),
                            Tone::Bad,
                            this.probe.as_ref(),
                        );
                        view.running = false;
                        view.stop_requested = false;
                        this.probe = Some(view);
                        this.sync_table(cx);
                        cx.notify();
                        false
                    }
                })
                .unwrap_or(false);
            if !started {
                return;
            }
            loop {
                let read = {
                    let client = Arc::clone(&client);
                    let base = base.clone();
                    let token = token.clone();
                    cx.background_spawn(async move { client.read_probes(&base, &token) })
                        .await
                };
                let running = this
                    .update(cx, |this, cx| {
                        let next = match read {
                            Ok(payload) => parse_probe_snapshot(
                                &payload,
                                this.probe_batch.as_deref(),
                                this.catalog.as_ref(),
                            )
                            .unwrap_or_else(|reason| probe_failure(reason, this.probe.as_ref())),
                            Err(reason) => probe_failure(reason, this.probe.as_ref()),
                        };
                        if batch.len() > 1
                            && !next.running
                            && !next.stop_requested
                            && next.tone != Tone::Bad
                        {
                            this.batch_finished(cx);
                        }
                        this.probe = Some(next);
                        this.probe_loading = false;
                        this.prune_selection();
                        this.sync_table(cx);
                        cx.notify();
                        this.probe
                            .as_ref()
                            .map(|probe| probe.running)
                            .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
            }
        })
        .detach();
    }

    fn stop_probe(&mut self, cx: &mut Context<Self>) {
        if self.speed.running {
            self.speed.stopping = true;
            self.speed.status = "已请求停止，当前请求结束后停止测速".into();
            cx.notify();
            return;
        }
        if !self.services.gateway_running() {
            self.set_probe_status("本机网关未运行，无法停止上下文探测".to_string(), Tone::Bad);
            cx.notify();
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.set_probe_status(format!("控制令牌不可用：{reason}"), Tone::Bad);
                cx.notify();
                return;
            }
        };
        let client = Arc::clone(&self.sources.probe);
        let base = self.services.base_url();
        self.set_probe_status("正在请求停止…".to_string(), Tone::Warn);
        self.sync_table(cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.stop_probes(&base, &token) })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(payload) => {
                        let stopped = payload
                            .get("stopped")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if stopped {
                            this.set_probe_status(
                                "已请求停止：在途请求返回后不再开始后续模型".to_string(),
                                Tone::Warn,
                            );
                            if let Some(probe) = &mut this.probe {
                                probe.stop_requested = true;
                                probe.running = true;
                            }
                        } else {
                            this.set_probe_status(
                                "当前没有运行中的探测批次".to_string(),
                                Tone::Neutral,
                            );
                            if let Some(probe) = &mut this.probe {
                                probe.stop_requested = false;
                                probe.running = false;
                            }
                        }
                    }
                    Err(reason) => {
                        this.set_probe_status(format!("停止失败：{reason}"), Tone::Bad);
                    }
                }
                this.sync_table(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn retry_probe(&mut self, cx: &mut Context<Self>) {
        self.read_probe_snapshot(cx);
    }

    pub(crate) fn show_history(&mut self, cx: &mut Context<Self>) {
        self.history_expanded = true;
        cx.notify();
    }
    fn batch_finished(&self, cx: &mut Context<Self>) {
        if self
            .services
            .config_snapshot()
            .settings
            .notifications
            .allows("batch")
        {
            cx.show_system_notification(
                crate::app::notify::Notification {
                    tag: "batch",
                    title: "模型批量测试已完成".into(),
                    body: "点击查看模型测试历史".into(),
                }
                .system(),
            );
        }
    }
    fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.history_expanded = !self.history_expanded;
        cx.notify();
    }

    fn toggle_model(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.testing() {
            return;
        }
        let rows = self.probe_rows();
        toggle_probe_model(&mut self.selection, &rows, id);
        self.sync_table(cx);
        cx.notify();
    }

    fn select_all_models(&mut self, cx: &mut Context<Self>) {
        let rows = self.probe_rows();
        select_all_probes(&mut self.selection, &rows, self.catalog.as_ref());
        self.sync_table(cx);
        cx.notify();
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        clear_probe_selection(&mut self.selection);
        self.sync_table(cx);
        cx.notify();
    }

    fn model_copy_finished(
        &mut self,
        id: &str,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.copy_error = None;
                self.copied_model = Some(id.to_string());
                let copied = id.to_string();
                self.copied_reset = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1500))
                        .await;
                    this.update(cx, |this, cx| {
                        if this.copied_model.as_deref() == Some(copied.as_str()) {
                            this.copied_model = None;
                            this.sync_table(cx);
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
            Err(error) => {
                self.copied_model = None;
                self.copied_reset = None;
                self.copy_error = Some(format!("复制模型 ID 失败：{error}"));
            }
        }
        self.sync_table(cx);
        cx.notify();
    }

    fn prune_selection(&mut self) {
        let rows = self.probe_rows();
        self.selection
            .retain(|id| rows.iter().any(|row| &row.model_id == id));
    }

    fn probe_rows(&self) -> Vec<ProbeRow> {
        let mut rows: Vec<ProbeRow> = self
            .catalog
            .as_ref()
            .map(|catalog| {
                catalog
                    .models
                    .iter()
                    .map(|model| ProbeRow {
                        model_id: model.id.clone(),
                        name: model.name.clone(),
                        state: "未测".to_string(),
                        summary: "尚未执行上下文探测".to_string(),
                        tone: Tone::Neutral,
                        selected: false,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(probe) = &self.probe {
            for row in &probe.rows {
                // A probe record can outlive its model. Only rows that the
                // catalog actually renders are eligible for the next batch.
                if let Some(known) = rows.iter_mut().find(|known| known.model_id == row.model_id) {
                    *known = row.clone();
                }
            }
        }
        rows
    }

    fn ensure_probe_view(&mut self) {
        if self.probe.is_some() {
            return;
        }
        let rows = self.probe_rows();
        self.probe = Some(ProbeView {
            status: "尚未执行上下文探测".to_string(),
            tone: Tone::Neutral,
            running: false,
            stop_requested: false,
            progress: String::new(),
            budget: "请求预算：不可用".to_string(),
            rows,
            history: Vec::new(),
        });
    }

    fn set_probe_status(&mut self, status: String, tone: Tone) {
        self.ensure_probe_view();
        if let Some(probe) = &mut self.probe {
            probe.status = status;
            probe.tone = tone;
        }
    }

    fn table_entries(&self) -> Vec<ModelTableEntry> {
        let probe_by_id: BTreeMap<&str, &ProbeRow> = self
            .probe
            .as_ref()
            .map(|probe| {
                probe
                    .rows
                    .iter()
                    .map(|row| (row.model_id.as_str(), row))
                    .collect()
            })
            .unwrap_or_default();
        let mut entries = Vec::new();
        if let Some(catalog) = &self.catalog {
            for model in &catalog.models {
                let probe = probe_by_id.get(model.id.as_str());
                let last = self
                    .speed
                    .samples
                    .iter()
                    .rev()
                    .find(|sample| sample.model == model.id);
                entries.push(ModelTableEntry {
                    first: last.and_then(|s| s.first()),
                    rate: last.and_then(|s| s.rate()),
                    id: model.id.clone(),
                    name: model.name.clone(),
                    context: model.context.clone(),
                    probe_summary: probe
                        .map(|row| {
                            if let Some(value) = row.summary.strip_prefix('≥') {
                                format!("≥ {value}")
                            } else {
                                row.state.clone()
                            }
                        })
                        .unwrap_or_else(|| "未测".into()),
                    selected: self.selection.iter().any(|id| id == &model.id),
                    testing: self.testing(),
                    copied: self.copied_model.as_deref() == Some(model.id.as_str()),
                });
            }
        }
        if let Some(column) = self.sort {
            column.sort(&mut entries, self.descending);
        }
        entries
    }

    fn empty_table_label(&self) -> String {
        match &self.catalog {
            None => "尚未读取模型目录".to_string(),
            Some(catalog) if catalog.empty => "UM 目录是空的：无模型".to_string(),
            Some(catalog) if catalog.tone == Tone::Bad && catalog.models.is_empty() => {
                "读取模型目录失败".to_string()
            }
            Some(_) => "没有可显示的模型".to_string(),
        }
    }

    fn ensure_list_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ListState<ModelTableDelegate>> {
        if let Some(state) = &self.list_state {
            return state.clone();
        }
        let entries = self.table_entries();
        let empty_label = self.empty_table_label();
        let weak = cx.entity().downgrade();
        let on_toggle: Rc<dyn Fn(&str, &mut Window, &mut gpui_kit::App)> =
            Rc::new(move |id, _window, cx| {
                if let Some(page) = weak.upgrade() {
                    page.update(cx, |page, cx| page.toggle_model(id, cx));
                }
            });
        let weak = cx.entity().downgrade();
        let on_copy: Rc<dyn Fn(&str, &mut Window, &mut gpui_kit::App)> =
            Rc::new(move |id, _window, cx| {
                if let Some(page) = weak.upgrade() {
                    let result = clipboard::write_in_app(id, cx);
                    page.update(cx, |page, cx| page.model_copy_finished(id, result, cx));
                }
            });
        let delegate =
            ModelTableDelegate::new(entries, empty_label, Some(on_toggle), Some(on_copy));
        let state = cx.new(|cx| ListState::new(delegate, window, cx));
        self.list_state = Some(state.clone());
        state
    }

    fn sync_table(&mut self, cx: &mut Context<Self>) {
        let entries = self.table_entries();
        let empty_label = self.empty_table_label();
        let Some(list) = self.list_state.clone() else {
            return;
        };
        list.update(cx, |state, cx| {
            if state.delegate().entries() != entries.as_slice() {
                state.delegate_mut().set_entries(entries);
                state.delegate_mut().set_empty_label(empty_label);
                cx.notify();
            }
        });
    }
}

fn probe_view_with_status(status: String, tone: Tone, previous: Option<&ProbeView>) -> ProbeView {
    match previous {
        Some(previous) => ProbeView {
            status,
            tone,
            rows: previous.rows.clone(),
            history: previous.history.clone(),
            ..previous.clone()
        },
        None => ProbeView {
            status,
            tone,
            running: false,
            stop_requested: false,
            progress: String::new(),
            budget: "请求预算：不可用".to_string(),
            rows: Vec::new(),
            history: Vec::new(),
        },
    }
}

impl Render for ModelsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_state = self.ensure_list_state(window, cx);
        let catalog_status = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.status.clone())
            .unwrap_or_else(|| "尚未读取模型目录".to_string());
        let catalog_tone = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.tone)
            .unwrap_or(Tone::Neutral);
        // Clipboard failures are local to the copy action. Keep the last
        // catalog result intact for both the table and the overview.
        let danger = cx.theme().danger;
        let warning = |id: &'static str, reason: String| {
            div()
                .id(id)
                .test_support()
                .aria_label(reason.clone())
                .w_full()
                .text_sm()
                .text_color(danger)
                .whitespace_normal()
                .child(reason)
        };
        let model_count = self.catalog.as_ref().map_or(0, |c| c.models.len());

        let probe_status = self
            .probe
            .as_ref()
            .filter(|p| {
                p.running || p.stop_requested || p.tone != Tone::Neutral || !p.history.is_empty()
            })
            .map(|probe| probe.status.clone())
            .unwrap_or_default();
        let probe_tone = self
            .probe
            .as_ref()
            .map(|probe| probe.tone)
            .unwrap_or(Tone::Neutral);
        let probe_progress = self
            .probe
            .as_ref()
            .map(|probe| probe.progress.clone())
            .unwrap_or_default();
        let probe_budget = self
            .probe
            .as_ref()
            .map(|probe| probe.budget.clone())
            .unwrap_or_else(|| "请求预算：不可用".to_string());
        let probe_running = self
            .probe
            .as_ref()
            .map(|probe| probe.running)
            .unwrap_or(false);
        let probe_stop_requested = self
            .probe
            .as_ref()
            .map(|probe| probe.stop_requested)
            .unwrap_or(false);
        let probe_history = self
            .probe
            .as_ref()
            .map(|probe| probe.history.clone())
            .unwrap_or_default();
        let mut history: Vec<_> = self
            .speed
            .samples
            .iter()
            .rev()
            .map(|s| s.history())
            .collect();
        history.extend(probe_history);
        let speed = &self.speed;
        let showing_speed = speed.running
            || (!probe_running && probe_tone != Tone::Bad && !speed.status.is_empty());
        let mut status = if showing_speed {
            speed.status.clone()
        } else {
            probe_status
        };
        if let Some(error) = &speed.error {
            if !status.is_empty() {
                status.push_str(" · ");
            }
            status.push_str(error);
        }
        let mode = if speed.running {
            use gpui_kit::component::{Disableable as _, Sizable as _};
            Button::new("models-speed-mode-menu")
                .small()
                .compact()
                .disabled(true)
                .label(if speed.standard {
                    "标准测速 · 3 次"
                } else {
                    "快速测速 · 1 次"
                })
                .dropdown_caret(true)
                .into_any_element()
        } else {
            picker(
                "models-speed-mode",
                "测速模式",
                speed.standard,
                [
                    (false, "快速测速 · 1 次".to_owned(), "quick".to_owned()),
                    (true, "标准测速 · 3 次".to_owned(), "standard".to_owned()),
                ],
                cx.listener(|page, standard, _, cx| {
                    if !page.speed.running {
                        page.speed.standard = *standard;
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
        };
        let weak = cx.entity().downgrade();
        let on_speed = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.start_speed(cx));
            }
        };
        let selection_count = self.selection.len();
        let history_expanded = self.history_expanded;

        let weak = cx.entity().downgrade();
        let refresh = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| {
                    page.manual_catalog_refresh = true;
                    page.read_catalog(cx);
                });
            }
        };
        let weak = cx.entity().downgrade();
        let on_start = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.start_probe(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_stop = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.stop_probe(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_select_all = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.select_all_models(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_clear_selection = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.clear_selection(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_toggle_history = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.toggle_history(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_retry = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.retry_probe(cx));
            }
        };

        let weak = cx.entity().downgrade();
        let header = table_header(cx, self.sort, self.descending, move |column, cx| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| {
                    page.descending = page.sort == Some(column) && !page.descending;
                    page.sort = Some(column);
                    page.sync_table(cx);
                    cx.notify();
                });
            }
        });
        // A vertical wheel must move the list or page, never the model ID column.
        // Keep the scrollbar outside the moving content so it stays reachable.
        let columns_scroll = self.columns_scroll.clone();
        let catalog_table = div()
            .id("models-catalog-status")
            .test_support()
            .aria_label(catalog_status.clone())
            .relative()
            .w_full()
            // Let the table take the height left by the tools and history.
            // On short windows the outer page still scrolls to the last row.
            .flex_1()
            .min_h(crate::app::theme::metric(cx, 188., 168.))
            .child(gpui_kit::container_query(move |size, _, cx| {
                let min_width = crate::app::theme::metric(cx, 790., 790.);
                // The horizontal GPUI track overlays 16 px of its host.
                let height = if size.width < min_width {
                    size.height - gpui_kit::px(16.)
                } else {
                    size.height
                };
                div()
                    .id("models-table-wrap")
                    .w_full()
                    .h(height)
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&columns_scroll)
                    .child(
                        v_flex().size_full().min_w(min_width).child(header).child(
                            div()
                                .id("models-table")
                                .test_support()
                                .w_full()
                                .flex_1()
                                .min_h_0()
                                .child(List::new(&list_state).scrollbar_visible(true).size_full()),
                        ),
                    )
            }))
            .horizontal_scrollbar(&self.columns_scroll);
        v_flex()
            .id("page-models")
            .test_support()
            .aria_label("模型目录")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div().px_4().pt_3().pb_1().child(
                    PageHeader::new("page-models-header", "模型目录").actions(
                        refresh_button(
                            "models-refresh",
                            "模型目录",
                            self.manual_catalog_refresh,
                            cx,
                        )
                        .on_click(move |_, window, cx| refresh(window, cx)),
                    ),
                ),
            )
            .child(
                gpui_kit::component::v_flex()
                    .relative()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id("page-models-scroll")
                            .test_support()
                            .size_full()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&self.page_scroll)
                            .px_4()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                ProbePanel::new(
                                    mode,
                                    model_count,
                                    status,
                                    if showing_speed {
                                        Tone::Neutral
                                    } else {
                                        probe_tone
                                    },
                                    if showing_speed {
                                        speed.progress.clone()
                                    } else {
                                        probe_progress
                                    },
                                    if showing_speed {
                                        String::new()
                                    } else {
                                        probe_budget
                                    },
                                    speed.running || probe_running,
                                    if speed.running {
                                        speed.stopping
                                    } else {
                                        probe_stop_requested
                                    },
                                    selection_count,
                                    history,
                                    history_expanded,
                                )
                                .on_start(on_start)
                                .on_stop(on_stop)
                                .on_select_all(on_select_all)
                                .on_clear_selection(on_clear_selection)
                                .on_toggle_history(on_toggle_history)
                                .on_retry(on_retry)
                                .on_speed(on_speed),
                            )
                            .when(history_expanded, |list| {
                                list.children(
                                    self.speed.samples.iter().rev().enumerate().filter_map(
                                        |(i, sample)| {
                                            if sample.result == "成功" {
                                                return None;
                                            }
                                            let id = sample.request_id.clone()?;
                                            Some(
                                                Button::new(format!("speed-evidence-{i}"))
                                                    .compact()
                                                    .label(format!(
                                                        "{} · {} · 查看请求 {}",
                                                        sample.model, sample.result, id
                                                    ))
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        cx.emit(
                                                            crate::app::evidence::Target::Request(
                                                                id.clone(),
                                                            ),
                                                        )
                                                    })),
                                            )
                                        },
                                    ),
                                )
                            })
                            .when(
                                catalog_tone == Tone::Bad || catalog_tone == Tone::Warn,
                                |list| {
                                    list.child(warning("models-catalog-warning", catalog_status))
                                },
                            )
                            .when_some(self.copy_error.clone(), |list, reason| {
                                list.child(warning("models-copy-error", reason))
                            })
                            .child(catalog_table),
                    )
                    .child(crate::app::components::scroll_rail(
                        "page-models-scroll-rail",
                        &self.page_scroll,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::LoadOutcome;
    use crate::config::DesktopConfig;
    use crate::gateway::{GatewayState, GatewayStatus, InstancePaths};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{px, size, TestAppContext, VisualTestContext};
    use std::sync::Mutex;

    #[gpui_kit::test]
    fn retrying_a_model_copy_clears_only_the_clipboard_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let paths = InstancePaths::under(dir.path());
        let status = GatewayStatus {
            state: GatewayState::Stopped,
            port: 7999,
            base_url: paths.base_url(7999),
            supervision_log: paths.supervision_log.clone(),
        };
        let services = Arc::new(Services::new(
            paths,
            None,
            DesktopConfig::default(),
            LoadOutcome::Missing,
            Arc::new(Mutex::new(status)),
            Arc::new(Mutex::new(None)),
        ));
        let page = cx.new(|cx| {
            let mut page = ModelsPage::new(cx, services);
            let catalog = crate::models::parse_catalog(&serde_json::json!({
                "models": [{"id":"atlas"}]
            }))
            .unwrap();
            page.catalog = Some(catalog_failure("目录暂时不可用".into(), Some(&catalog)));
            page
        });
        let handle = cx.open_window(size(px(1060.), px(900.)), |window, cx| {
            Root::new(page.clone(), window, cx)
        });
        let mut window = VisualTestContext::from_window(handle.into(), cx);
        window.update(|w, cx| {
            w.render_frame(cx);
            let catalog = w.find("models-catalog-warning").label().unwrap().to_owned();
            assert!(catalog.contains("目录暂时不可用"));
            page.update(cx, |page, cx| {
                page.model_copy_finished("atlas", Err("剪贴板被占用".into()), cx);
            });
            w.render_frame(cx);
            assert_eq!(
                w.find("models-catalog-warning").label(),
                Some(catalog.as_str())
            );
            assert_eq!(
                w.find("models-copy-error").label(),
                Some("复制模型 ID 失败：剪贴板被占用")
            );
            assert!(cx.is_test());
            w.click("model-copy-atlas", cx);
            w.render_frame(cx);
            assert_eq!(w.find("model-copy-atlas").label(), Some("已复制模型 ID"));
            assert!(w.try_find("models-copy-error").is_none());
            assert_eq!(
                w.find("models-catalog-warning").label(),
                Some(catalog.as_str())
            );
        });
    }
}
