//! The settings page (#175): UM account, local gateway, appearance/refresh and
//! data/export.
//!
//! Every write is explicit: the account form saves or clears only on a click,
//! clearing needs a second confirmation, and a port switch waits for the target
//! port and the in-flight requests before changing the saved port. Reads go
//! through the injected [`SettingsSources`], so the GPUI window tests never touch
//! a live gateway or the real startup registry.

mod appearance;
mod capture;
mod limits;
mod migration;
mod navigation;
mod retention;
mod updates;

use navigation::Navigation;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app::components::switch::Switch;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, App, Context, Entity, EventEmitter, IntoElement, ParentElement, Render,
    Styled, Subscription, Window,
};

use crate::access_info::{self, AccessInfoReader, AccessInfoView, HttpAccessInfoReader};
use crate::account::{self, AuthAdmin, AuthRead, HttpAuthAdmin, LoadOutcome};
use crate::app::components::{
    access_modal::{AccessModal, ConnectivityProbe, HttpConnectivityProbe},
    copy_button::CopyButton,
    export_button, export_job, icon_button, info_button,
    page_header::PageHeader,
    refresh_button,
    selectable::SelectableNotice,
};
use crate::app::notify;
use crate::app::services::{
    GatewayInstanceBinding, GatewayInstanceIdentity, GatewayReadTargetError, Services,
};
use crate::app::theme;
use crate::app::SettingsEvent;
use crate::config::{self, AccentMode, AutoRefresh, SidebarMode, ThemeMode};
use crate::gateway::{self, GatewayState, PortSwitch, PortSwitchProgress, StopReason};
use crate::launch_at_login::{LoginLaunch, WindowsLoginLaunch};
use crate::overview::Tone;
use crate::port_audit::{self, GatewayPortProbe, PortAuditRow, PortProbe};
use crate::usage;

/// The gateway-port switch edge. Production wraps the real
/// [`crate::gateway::GatewaySupervisor`]; the window tests inject a fake.
pub trait PortSwitchBackend: Send + Sync {
    fn switch_port(&self, port: u16, progress: &mut dyn FnMut(PortSwitchProgress)) -> PortSwitch;

    fn switch_port_observed(
        &self,
        _source: Option<GatewayInstanceBinding>,
        port: u16,
        progress: &mut dyn FnMut(PortSwitchProgress),
    ) -> PortSwitchCompletion {
        PortSwitchCompletion {
            outcome: self.switch_port(port, progress),
            publication: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatewayPublication {
    pub generation: u64,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSwitchCompletion {
    pub outcome: PortSwitch,
    pub publication: Option<GatewayPublication>,
}

/// The production port switch: the app's own supervisor plus the saved config.
pub struct SupervisorPortSwitch {
    services: Arc<Services>,
}

impl PortSwitchBackend for SupervisorPortSwitch {
    fn switch_port(
        &self,
        new_port: u16,
        progress: &mut dyn FnMut(PortSwitchProgress),
    ) -> PortSwitch {
        self.switch_port_observed(None, new_port, progress).outcome
    }

    fn switch_port_observed(
        &self,
        source: Option<GatewayInstanceBinding>,
        new_port: u16,
        progress: &mut dyn FnMut(PortSwitchProgress),
    ) -> PortSwitchCompletion {
        let mut guard = self
            .services
            .supervisor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let current_binding = self.services.gateway_instance_binding();
        if source.is_some_and(|source| source != current_binding) {
            return PortSwitchCompletion {
                outcome: PortSwitch::Rejected {
                    from: current_binding.port,
                    to: new_port,
                    reason: "网关端口已变化，请重新预览".to_string(),
                },
                publication: Some(GatewayPublication {
                    generation: current_binding.generation,
                    port: current_binding.port,
                }),
            };
        }
        let current = self.services.port.load(Ordering::SeqCst);
        let Some(supervisor) = guard.as_mut() else {
            return PortSwitchCompletion {
                outcome: PortSwitch::Rejected {
                    from: current,
                    to: new_port,
                    reason: "本机网关监督不可用，无法切换端口".to_string(),
                },
                publication: Some(GatewayPublication {
                    generation: current_binding.generation,
                    port: current_binding.port,
                }),
            };
        };
        let services = Arc::clone(&self.services);
        let outcome = supervisor.switch_port_with_progress(
            new_port,
            &mut |port| {
                let mut config = services.config_snapshot();
                config.model_api_port = port;
                let path = services.config_path.as_deref().ok_or("无法定位配置文件")?;
                config::save_to(path, &config)?;
                services.store_config(&config);
                Ok(())
            },
            progress,
            &|| false,
        );
        let status = supervisor.status();
        let transition = matches!(
            outcome,
            PortSwitch::Switched { .. }
                | PortSwitch::Restored { .. }
                | PortSwitch::RestoreFailed { .. }
                | PortSwitch::Unconfirmed { .. }
        );
        let changed = self.services.gateway_status() != status
            || self.services.port.load(Ordering::SeqCst) != status.port;
        let generation = if transition || changed {
            self.services.publish_gateway_status(status.clone())
        } else {
            self.services.gateway_instance_generation()
        };
        PortSwitchCompletion {
            outcome,
            publication: Some(GatewayPublication {
                generation,
                port: status.port,
            }),
        }
    }
}

/// The read/write seams the settings page consumes.
pub struct SettingsSources {
    pub auth: Arc<dyn AuthAdmin>,
    pub access_info: Arc<dyn AccessInfoReader>,
    pub port_switch: Arc<dyn PortSwitchBackend>,
    pub port_probe: Arc<dyn PortProbe>,
    pub login_launch: Arc<dyn LoginLaunch>,
    pub connectivity: Arc<dyn ConnectivityProbe>,
}

impl SettingsSources {
    pub fn production(services: Arc<Services>) -> Self {
        Self {
            auth: Arc::new(HttpAuthAdmin::new()),
            access_info: Arc::new(HttpAccessInfoReader::new()),
            port_switch: Arc::new(SupervisorPortSwitch { services }),
            port_probe: Arc::new(GatewayPortProbe),
            login_launch: Arc::new(WindowsLoginLaunch),
            connectivity: Arc::new(HttpConnectivityProbe::new()),
        }
    }
}

/// The readable text for one switch progress step.
pub fn progress_message(progress: PortSwitchProgress) -> String {
    match progress {
        PortSwitchProgress::Waiting { in_flight } => {
            format!("等待在途请求结束（剩余 {in_flight} 个）…")
        }
        PortSwitchProgress::Switching => "正在切换端口并重启本机网关…".to_string(),
        PortSwitchProgress::Restoring => "新端口不可用，正在恢复原端口…".to_string(),
    }
}

/// The visible result of one port switch.
pub fn switch_message(outcome: &PortSwitch) -> (String, Tone) {
    match outcome {
        PortSwitch::Unchanged { port } => (format!("端口未变化（仍为 {port}）"), Tone::Neutral),
        PortSwitch::Switched { from, to } => (
            format!("已从 {from} 切换到 {to}，本机网关已重启"),
            Tone::Good,
        ),
        PortSwitch::Rejected { from, to, reason } => (
            format!("无法切换到 {to}：{reason}；仍使用 {from}"),
            Tone::Bad,
        ),
        PortSwitch::Restored { from, to, reason } => (
            format!("无法切换到 {to}：{reason}；已恢复 {from}"),
            Tone::Warn,
        ),
        PortSwitch::RestoreFailed {
            from,
            to,
            reason,
            restore_error,
        } => (
            format!("无法切换到 {to}：{reason}；恢复 {from} 失败：{restore_error}"),
            Tone::Bad,
        ),
        PortSwitch::Unconfirmed { to, reason, .. } => {
            (format!("无法切换到 {to}：{reason}"), Tone::Bad)
        }
    }
}

fn save_message(applied: &str, result: Result<(), String>) -> (String, Tone) {
    match result {
        Ok(()) => (applied.to_string(), Tone::Good),
        Err(error) => (error, Tone::Bad),
    }
}

fn access_unavailable(cause: &str, reason: String, tone: Tone) -> AccessInfoView {
    AccessInfoView {
        address: String::new(),
        full_base_url: String::new(),
        interface_type: format!("不可用（{cause}）"),
        hints: Vec::new(),
        status: reason,
        tone,
        connected: false,
        address_available: false,
        address_note: String::new(),
    }
}

fn access_not_running(reason: String, state: &str, detail: &str, port: u16) -> AccessInfoView {
    let address = format!("http://127.0.0.1:{port}");
    let (status, address_note) = if state == "已停止" && detail == "本机网关未运行" {
        (
            "网关未运行，接入信息未读取".to_string(),
            "网关未运行，地址为当前配置".to_string(),
        )
    } else {
        (
            format!("网关未运行（{reason}）"),
            format!("网关未运行，地址为当前配置；{reason}"),
        )
    };
    AccessInfoView {
        address: address.clone(),
        full_base_url: format!("{address}/v1"),
        interface_type: format!("不可用（本机网关{state}）"),
        hints: Vec::new(),
        status,
        tone: Tone::Neutral,
        connected: false,
        address_available: true,
        address_note,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct GatewaySnapshotKey {
    identity: Option<GatewayInstanceIdentity>,
    generation: u64,
}

pub struct SettingsPage {
    services: Arc<Services>,
    sources: SettingsSources,
    navigation: Navigation,
    appearance: appearance::Appearance,
    retention: retention::Panel,
    limits: limits::Editor,
    migration: migration::Panel,
    capture: capture::Panel,
    updates: updates::Panel,
    started: bool,
    saved: LoadOutcome,
    auth: Option<AuthRead>,
    auth_generation: u64,
    auth_read: Option<(u64, GatewayInstanceIdentity)>,
    auth_synced_snapshot: Option<GatewaySnapshotKey>,
    account_message: Option<(String, Tone)>,
    account_generation: u64,
    account_busy: Option<GatewayInstanceIdentity>,
    clear_confirm: bool,
    access: Option<AccessInfoView>,
    copy_address: Entity<CopyButton>,
    access_generation: u64,
    access_read: Option<(u64, GatewayInstanceIdentity)>,
    access_synced_snapshot: Option<GatewaySnapshotKey>,
    port_input: String,
    switching_port: bool,
    port_progress: Arc<Mutex<Option<PortSwitchProgress>>>,
    port_progress_text: Option<String>,
    port_status: Option<(String, Tone)>,
    port_audit_rows: Option<Vec<PortAuditRow>>,
    access_modal_open: bool,
    port_audit_open: bool,
    launch_enabled: Option<bool>,
    launch_status: Option<(String, Tone)>,
    preference_status: Option<(String, Tone)>,
    config_warning: Option<String>,
    exporting: Option<crate::usage::ExportCancel>,
    export_status: Option<(String, Tone)>,
    port_input_state: Option<Entity<InputState>>,
    export_dir_input: Option<Entity<InputState>>,
    subscriptions: Vec<Subscription>,
    access_modal: Entity<AccessModal>,
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        let sources = SettingsSources::production(services.clone());
        Self::new_with_sources(cx, services, sources)
    }

    pub fn new_with_sources(
        cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: SettingsSources,
    ) -> Self {
        let saved = account::load_from(&account::credentials_path(&services.paths.app_data));
        let port = services.port.load(Ordering::SeqCst);
        let access_modal = cx.new(|cx| {
            AccessModal::new(cx, services.clone(), Arc::clone(&sources.connectivity))
                .with_inline(true)
        });
        Self {
            services,
            sources,
            navigation: Navigation::new(cx),
            appearance: Default::default(),
            retention: Default::default(),
            limits: Default::default(),
            migration: Default::default(),
            capture: Default::default(),
            updates: Default::default(),
            started: false,
            saved,
            auth: None,
            auth_generation: 0,
            auth_read: None,
            auth_synced_snapshot: None,
            account_message: None,
            account_generation: 0,
            account_busy: None,
            clear_confirm: false,
            access: None,
            copy_address: cx.new(|cx| {
                CopyButton::new("settings-gateway-copy", "", cx).named("复制模型 API 地址")
            }),
            access_generation: 0,
            access_read: None,
            access_synced_snapshot: None,
            port_input: port.to_string(),
            switching_port: false,
            port_progress: Arc::new(Mutex::new(None)),
            port_progress_text: None,
            port_status: None,
            port_audit_rows: None,
            access_modal_open: false,
            port_audit_open: false,
            launch_enabled: None,
            launch_status: None,
            preference_status: None,
            config_warning: None,
            exporting: None,
            export_status: None,
            port_input_state: None,
            export_dir_input: None,
            subscriptions: Vec::new(),
            access_modal,
        }
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub fn saved(&self) -> &LoadOutcome {
        &self.saved
    }

    pub fn auth(&self) -> Option<&AuthRead> {
        self.auth.as_ref()
    }

    pub fn access(&self) -> Option<&AccessInfoView> {
        self.access.as_ref()
    }

    pub fn port_input(&self) -> &str {
        &self.port_input
    }

    pub fn switching_port(&self) -> bool {
        self.switching_port
    }

    pub fn port_status(&self) -> Option<&(String, Tone)> {
        self.port_status.as_ref()
    }

    pub fn launch_enabled(&self) -> Option<bool> {
        self.launch_enabled
    }

    pub fn port_audit_rows(&self) -> Option<&[PortAuditRow]> {
        self.port_audit_rows.as_deref()
    }

    pub fn export_status(&self) -> Option<&(String, Tone)> {
        self.export_status.as_ref()
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        self.start_updates(cx);
        self.observe_cleanup(cx);
        self.schedule_retention(cx);
        self.check_config(cx);
        self.reconcile_capture(cx);
        self.reload_saved(cx);
        self.refresh_auth(cx);
        self.refresh_access(cx);
        self.refresh_launch(cx);
    }

    fn check_config(&mut self, cx: &mut Context<Self>) {
        let path = self.services.config_path.clone();
        cx.spawn(async move |this, cx| {
            let warning = cx
                .background_spawn(async move {
                    match path {
                        Some(path) => config::write_blocker(&path),
                        None => Some("无法定位配置文件，本次偏好无法保存".to_string()),
                    }
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.config_warning = warning;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.check_config(cx);
        self.reconcile_capture(cx);
        self.reload_saved(cx);
        self.refresh_auth(cx);
        self.refresh_access(cx);
        cx.notify();
    }

    fn credentials_path(&self) -> PathBuf {
        account::credentials_path(&self.services.paths.app_data)
    }

    fn reload_saved(&mut self, cx: &mut Context<Self>) {
        let outcome = account::load_from(&self.credentials_path());
        self.services.set_credentials(outcome.clone());
        self.saved = outcome;
        cx.notify();
    }

    pub(crate) fn accept_status(
        &mut self,
        status: &crate::account::AuthStatus,
        instance: &GatewayInstanceIdentity,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.gateway_snapshot_key();
        if snapshot.identity.as_ref() != Some(instance) {
            return;
        }
        if self.account_busy.is_none() && self.auth_read.is_none() {
            self.auth = Some(AuthRead::Status(status.clone()));
            self.auth_synced_snapshot = Some(snapshot);
            if status.state == crate::account::AuthState::Valid {
                self.account_message = None;
            }
            cx.notify();
        }
    }

    fn refresh_auth(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.gateway_snapshot_key();
        if self
            .auth_read
            .as_ref()
            .is_some_and(|(_, identity)| Some(identity) == snapshot.identity.as_ref())
        {
            return;
        }
        self.auth_generation = self.auth_generation.wrapping_add(1);
        let generation = self.auth_generation;
        self.auth = None;
        self.auth_read = None;
        self.auth_synced_snapshot = None;
        let target = match self.services.gateway_read_target() {
            Ok(target) => target,
            Err(error) => {
                self.auth = Some(AuthRead::Unavailable(error.reason("认证状态")));
                self.auth_synced_snapshot = Some(snapshot);
                cx.notify();
                return;
            }
        };
        let token = target.token().clone();
        let base = target.base_url().to_string();
        let auth = Arc::clone(&self.sources.auth);
        let services = Arc::clone(&self.services);
        let read_services = Arc::clone(&services);
        let read_target = target.clone();
        self.auth_read = Some((generation, target.identity().clone()));
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    if !read_services.gateway_read_target_is_current(&read_target) {
                        return None;
                    }
                    let read = auth.read_status(&base, &token);
                    read_services
                        .gateway_read_target_is_current(&read_target)
                        .then_some(read)
                })
                .await;
            this.update(cx, |page, cx| {
                if page.auth_generation != generation {
                    return;
                }
                let (_, identity, snapshot_generation) = services.gateway_instance_state();
                let snapshot = GatewaySnapshotKey {
                    identity,
                    generation: snapshot_generation,
                };
                let current = snapshot.identity.as_ref() == Some(target.identity());
                page.auth = Some(if !current {
                    AuthRead::Unavailable("本机网关实例已变化，未读取认证状态".to_string())
                } else {
                    match read {
                        Some(Ok(status)) => AuthRead::Status(status),
                        Some(Err(reason)) => AuthRead::Unavailable(reason),
                        None => {
                            AuthRead::Unavailable("本机网关实例已变化，未读取认证状态".to_string())
                        }
                    }
                });
                page.auth_synced_snapshot = current.then_some(snapshot);
                if page
                    .auth_read
                    .as_ref()
                    .is_some_and(|(read_generation, _)| *read_generation == generation)
                {
                    page.auth_read = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_access(&mut self, view: AccessInfoView, cx: &mut Context<Self>) {
        self.access = Some(view);
        self.sync_address_copy(cx);
        cx.notify();
    }

    fn sync_address_copy(&self, cx: &mut Context<Self>) -> Option<&str> {
        let address = self
            .access
            .as_ref()
            .filter(|view| {
                !self.switching_port
                    && view.address_available
                    && self.access_synced_snapshot.as_ref() == Some(&self.gateway_snapshot_key())
            })
            .map(|view| view.address.as_str());
        let text = address.unwrap_or_default();
        if self.copy_address.read(cx).text() != text {
            self.copy_address
                .update(cx, |copy, cx| copy.set_text(text, cx));
        }
        address
    }

    fn refresh_access(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.gateway_snapshot_key();
        if self
            .access_read
            .as_ref()
            .is_some_and(|(_, identity)| Some(identity) == snapshot.identity.as_ref())
        {
            return;
        }
        self.access_generation += 1;
        let generation = self.access_generation;
        self.access_read = None;
        self.access_synced_snapshot = None;
        self.access = None;
        self.copy_address
            .update(cx, |copy, cx| copy.set_text("", cx));
        let target = match self.services.gateway_read_target() {
            Ok(target) => target,
            Err(error) => {
                let view = self.access_target_error(&error);
                self.access_synced_snapshot = Some(snapshot);
                self.show_access(view, cx);
                return;
            }
        };
        let token = target.token().clone();
        let base = target.base_url().to_string();
        let port = target.port();
        let reader = Arc::clone(&self.sources.access_info);
        let services = Arc::clone(&self.services);
        let read_services = Arc::clone(&services);
        let read_target = target.clone();
        self.access_read = Some((generation, target.identity().clone()));
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    if !read_services.gateway_read_target_is_current(&read_target) {
                        return None;
                    }
                    let read = access_info::read_access_info(&*reader, &base, &token);
                    read_services
                        .gateway_read_target_is_current(&read_target)
                        .then_some(read)
                })
                .await;
            this.update(cx, |page, cx| {
                if page.access_generation != generation {
                    return;
                }
                let (_, identity, snapshot_generation) = services.gateway_instance_state();
                let snapshot = GatewaySnapshotKey {
                    identity,
                    generation: snapshot_generation,
                };
                let current = snapshot.identity.as_ref() == Some(target.identity());
                let view = match read.filter(|_| current) {
                    Some(Ok(view)) => view,
                    Some(Err(reason)) => access_info::access_failure(reason, true, port),
                    None => access_unavailable(
                        "未确认本机网关",
                        "本机网关实例已变化，未读取接入信息".to_string(),
                        Tone::Warn,
                    ),
                };
                page.access_synced_snapshot = current.then_some(snapshot);
                page.show_access(view, cx);
                if page
                    .access_read
                    .as_ref()
                    .is_some_and(|(read_generation, _)| *read_generation == generation)
                {
                    page.access_read = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn gateway_snapshot_key(&self) -> GatewaySnapshotKey {
        let (_, identity, generation) = self.services.gateway_instance_state();
        GatewaySnapshotKey {
            identity,
            generation,
        }
    }

    fn access_target_error(&self, error: &GatewayReadTargetError) -> AccessInfoView {
        let reason = error.reason("接入信息");
        match error {
            GatewayReadTargetError::NotRunning {
                port,
                state,
                detail,
            } => access_not_running(reason, state, detail, *port),
            GatewayReadTargetError::Unconfirmed { .. }
            | GatewayReadTargetError::InstanceChanged { .. } => {
                access_unavailable("未确认本机网关", reason, Tone::Warn)
            }
            GatewayReadTargetError::TokenMissing { .. } => {
                access_unavailable("控制令牌尚未就绪", reason, Tone::Warn)
            }
            GatewayReadTargetError::TokenUnreadable { .. } => {
                access_unavailable("控制令牌不可用", reason, Tone::Bad)
            }
        }
    }

    fn refresh_launch(&mut self, cx: &mut Context<Self>) {
        match self.sources.login_launch.is_enabled() {
            Ok(enabled) => {
                self.launch_enabled = Some(enabled);
                self.launch_status = None;
            }
            Err(reason) => {
                self.launch_enabled = None;
                self.launch_status = Some((format!("无法读取开机自启状态：{reason}"), Tone::Bad));
            }
        }
        cx.notify();
    }

    fn apply_clear(&mut self, operation_generation: u64, cx: &mut Context<Self>) {
        let services = Arc::clone(&self.services);
        let (_, _, credentials) = services.gateway_snapshot();
        let applied = "已清除已保存的账号密码";
        cx.spawn(async move |this, cx| {
            let restarted = cx
                .background_spawn(async move {
                    let mut guard = services
                        .supervisor
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if services.gateway_snapshot().2 != credentials {
                        return Err("账号已变化，未重启本机网关");
                    }
                    let supervisor = guard.as_mut().ok_or("本机网关监督不可用")?;
                    supervisor.set_credentials(None);
                    let status = supervisor.restart(StopReason::CredentialsChanged);
                    Ok(services.publish_gateway_status(status))
                })
                .await;
            this.update(cx, |page, cx| {
                if page.account_generation != operation_generation {
                    return;
                }
                let (status, current, account) = page.services.gateway_snapshot();
                page.account_message = Some(match restarted {
                    Err(reason) => (format!("{applied}；{reason}"), Tone::Warn),
                    Ok(published) if published != current || account != credentials => (
                        "账号或本机网关已变化，请查看当前状态".to_string(),
                        Tone::Warn,
                    ),
                    Ok(_) if page.services.gateway_instance_running() => {
                        (format!("{applied}；本机网关已重启"), Tone::Good)
                    }
                    Ok(_) => (
                        format!("{applied}；网关重启失败：{}", status.state.detail()),
                        Tone::Bad,
                    ),
                });
                page.refresh_auth(cx);
                page.refresh_access(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn begin_clear(&mut self, cx: &mut Context<Self>) {
        self.clear_confirm = true;
        self.account_message = None;
        cx.notify();
    }

    fn cancel_clear(&mut self, cx: &mut Context<Self>) {
        self.clear_confirm = false;
        cx.notify();
    }

    fn confirm_clear(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.clear_confirm = false;
        self.account_generation = self.account_generation.wrapping_add(1);
        let generation = self.account_generation;
        self.account_busy = None;
        match account::clear(&self.credentials_path()) {
            Ok(cleared) => {
                self.saved = LoadOutcome::Missing;
                self.services.set_credentials(LoadOutcome::Missing);
                self.account_message = Some((
                    if cleared {
                        "已清除已保存的账号密码".to_string()
                    } else {
                        "没有已保存的账号密码".to_string()
                    },
                    if cleared { Tone::Good } else { Tone::Warn },
                ));
                self.apply_clear(generation, cx);
            }
            Err(error) => {
                self.account_message = Some((format!("清除失败：{error}"), Tone::Bad));
            }
        }
        cx.notify();
    }

    fn on_demand_login(&mut self, cx: &mut Context<Self>) {
        if self.account_operation_busy() {
            return;
        }
        let target = match self.services.gateway_read_target() {
            Ok(target) => target,
            Err(error) => {
                self.account_message = Some((
                    format!("无法按需登录：{}", error.reason("认证状态")),
                    Tone::Bad,
                ));
                cx.notify();
                return;
            }
        };
        let token = target.token().clone();
        let snapshot = self.gateway_snapshot_key();
        let status = match &self.auth {
            Some(AuthRead::Status(status))
                if self.auth_synced_snapshot.as_ref() == Some(&snapshot) =>
            {
                Some(status.clone())
            }
            _ => None,
        };
        let base = target.base_url().to_string();
        let auth = Arc::clone(&self.sources.auth);
        let services = Arc::clone(&self.services);
        self.account_generation = self.account_generation.wrapping_add(1);
        let generation = self.account_generation;
        self.account_busy = Some(target.identity().clone());
        self.account_message = Some(("正在核验当前凭据…".to_string(), Tone::Warn));
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    if !services.gateway_read_target_is_current(&target) {
                        return None;
                    }
                    let outcome = account::on_demand_login(&*auth, &base, &token, status.as_ref());
                    services
                        .gateway_read_target_is_current(&target)
                        .then_some(outcome)
                })
                .await;
            this.update(cx, |page, cx| {
                let Some(outcome) = page.finish_account_action(generation, outcome, cx) else {
                    return;
                };
                let (message, tone) = account::on_demand_message(&outcome);
                page.account_message = Some((message, tone));
                match &outcome {
                    account::OnDemandLogin::LoginStarted { status, .. } => {
                        page.auth = Some(AuthRead::Status(status.clone()));
                    }
                    account::OnDemandLogin::AlreadyValid {
                        status: Some(status),
                        ..
                    } => {
                        page.auth = Some(AuthRead::Status(status.clone()));
                    }
                    _ => page.refresh_auth(cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn manual_takeover(&mut self, cx: &mut Context<Self>) {
        if self.account_operation_busy() {
            return;
        }
        let target = match self.services.gateway_read_target() {
            Ok(target) => target,
            Err(error) => {
                self.account_message = Some((
                    format!("无法打开可见登录窗口：{}", error.reason("认证状态")),
                    Tone::Bad,
                ));
                cx.notify();
                return;
            }
        };
        let token = target.token().clone();
        let base = target.base_url().to_string();
        let auth = Arc::clone(&self.sources.auth);
        let services = Arc::clone(&self.services);
        self.account_generation = self.account_generation.wrapping_add(1);
        let generation = self.account_generation;
        self.account_busy = Some(target.identity().clone());
        self.account_message = Some(("正在打开可见登录窗口…".to_string(), Tone::Warn));
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    if !services.gateway_read_target_is_current(&target) {
                        return None;
                    }
                    let read = auth.start_visible_login(&base, &token);
                    services
                        .gateway_read_target_is_current(&target)
                        .then_some(read)
                })
                .await;
            this.update(cx, |page, cx| {
                let Some(read) = page.finish_account_action(generation, read, cx) else {
                    return;
                };
                page.account_message = Some(match read {
                    Ok(status) => {
                        page.auth = Some(AuthRead::Status(status));
                        ("已打开可见登录窗口".to_string(), Tone::Good)
                    }
                    Err(reason) => (format!("打开可见登录窗口失败：{reason}"), Tone::Bad),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_account_action<T>(
        &mut self,
        generation: u64,
        reply: Option<T>,
        cx: &mut Context<Self>,
    ) -> Option<T> {
        if self.account_generation != generation {
            return None;
        }
        // A same-port restart can occur after the worker returns and before this UI turn.
        let identity = self.account_busy.take()?;
        if self.services.gateway_instance_identity().as_ref() == Some(&identity) {
            if let Some(value) = reply {
                return Some(value);
            }
        }
        self.account_message = Some((
            "本机网关实例已变化，本次登录操作结果已丢弃".to_string(),
            Tone::Warn,
        ));
        self.refresh_auth(cx);
        cx.notify();
        None
    }

    fn account_operation_busy(&self) -> bool {
        self.account_busy.as_ref().is_some_and(|identity| {
            self.services.gateway_instance_identity().as_ref() == Some(identity)
        })
    }

    fn begin_port_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.switching_port {
            return;
        }
        let port = match config::validate_port(&self.port_input) {
            Ok(port) => port,
            Err(reason) => {
                self.port_status = Some((reason, Tone::Bad));
                cx.notify();
                return;
            }
        };
        let current = self.services.port.load(Ordering::SeqCst);
        if port == current {
            self.port_status = Some((format!("端口未变化（仍为 {current}）"), Tone::Neutral));
            cx.notify();
            return;
        }
        if let Err(reason) = gateway::port_available(port) {
            self.port_status = Some((reason, Tone::Bad));
            cx.notify();
            return;
        }
        self.switching_port = true;
        self.port_progress_text = Some("正在准备端口切换…".to_string());
        self.port_status = None;
        *self
            .port_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;

        let backend = Arc::clone(&self.sources.port_switch);
        let progress = Arc::clone(&self.port_progress);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let completion = cx
                .background_spawn(async move {
                    let slot = Arc::clone(&progress);
                    let mut callback = move |step| {
                        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(step);
                    };
                    backend.switch_port_observed(None, port, &mut callback)
                })
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |page, cx| {
                    page.finish_port_switch(completion, window, cx)
                })
                .ok();
            });
        })
        .detach();

        self.watch_port_switch(cx);
    }

    fn watch_port_switch(&self, cx: &mut Context<Self>) {
        // Manual changes and imported settings share this transition.
        self.sync_address_copy(cx);
        let progress = Arc::clone(&self.port_progress);
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let Some(entity) = weak.upgrade() else {
                break;
            };
            let running = entity.update(cx, |page, cx| {
                if let Some(step) = *progress
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                {
                    let text = progress_message(step);
                    if page.port_progress_text.as_deref() != Some(text.as_str()) {
                        page.port_progress_text = Some(text);
                        cx.notify();
                    }
                }
                page.switching_port
            });
            if !running {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    fn reflect_port(&mut self, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        self.port_input = port.to_string();
        if let Some(input) = &self.port_input_state {
            input.update(cx, |input, cx| {
                input.set_value(self.port_input.clone(), window, cx);
            });
        }
    }

    fn finish_port_switch(
        &mut self,
        completion: PortSwitchCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PortSwitchCompletion {
            outcome,
            publication,
        } = completion;
        self.switching_port = false;
        self.port_progress_text = None;
        *self
            .port_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let (status, identity, current) = self.services.gateway_instance_state();
        let snapshot = GatewaySnapshotKey {
            identity,
            generation: current,
        };
        let actual = status.port;
        let superseded = publication
            .is_some_and(|published| current != published.generation || actual != published.port)
            || match &outcome {
                PortSwitch::Switched { to, .. } => actual != *to,
                PortSwitch::Restored { from, .. } | PortSwitch::Rejected { from, .. } => {
                    actual != *from
                }
                PortSwitch::Unchanged { port } => actual != *port,
                PortSwitch::Unconfirmed { from, .. } => actual != *from,
                PortSwitch::RestoreFailed { .. } => false,
            };
        let changed = matches!(
            outcome,
            PortSwitch::Switched { .. }
                | PortSwitch::Restored { .. }
                | PortSwitch::RestoreFailed { .. }
                | PortSwitch::Unconfirmed { .. }
        );
        if superseded || changed {
            self.reflect_port(actual, window, cx);
        }
        if changed || superseded || matches!(outcome, PortSwitch::Rejected { .. }) {
            self.refresh_port_reads_if_needed(&snapshot, cx);
        }
        self.sync_address_copy(cx);
        self.port_status = Some(if superseded {
            (format!("网关状态已变化，当前端口为 {actual}"), Tone::Warn)
        } else {
            switch_message(&outcome)
        });
        cx.notify();
    }

    fn refresh_port_reads_if_needed(
        &mut self,
        snapshot: &GatewaySnapshotKey,
        cx: &mut Context<Self>,
    ) {
        let auth_in_flight = self
            .auth_read
            .as_ref()
            .is_some_and(|(_, read)| Some(read) == snapshot.identity.as_ref());
        if !auth_in_flight && self.auth_synced_snapshot.as_ref() != Some(snapshot) {
            self.refresh_auth(cx);
        }
        let access_in_flight = self
            .access_read
            .as_ref()
            .is_some_and(|(_, read)| Some(read) == snapshot.identity.as_ref());
        if !access_in_flight && self.access_synced_snapshot.as_ref() != Some(snapshot) {
            self.refresh_access(cx);
        }
    }

    fn open_port_audit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let own_port = self.services.port.load(Ordering::SeqCst);
        self.port_audit_rows = Some(port_audit::audit_rows(own_port, &*self.sources.port_probe));
        self.port_audit_open = true;
        cx.notify();
    }

    fn open_access_modal(&mut self, cx: &mut Context<Self>) {
        self.access_modal.update(cx, |modal, cx| modal.refresh(cx));
        self.access_modal_open = true;
        cx.notify();
    }

    fn close_access_modal(&mut self, cx: &mut Context<Self>) {
        self.access_modal_open = false;
        cx.notify();
    }

    fn close_port_audit(&mut self, cx: &mut Context<Self>) {
        self.port_audit_open = false;
        cx.notify();
    }

    fn set_launch(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                self.launch_status = Some((format!("无法定位当前程序：{error}"), Tone::Bad));
                cx.notify();
                return;
            }
        };
        match self.sources.login_launch.set(enabled, &exe) {
            Ok(()) => {
                self.launch_enabled = Some(enabled);
                let mut config = self.services.config_snapshot();
                let result = config::apply_launch_at_login(
                    self.services.config_path.as_deref(),
                    &mut config,
                    enabled,
                );
                self.services.store_config(&config);
                let label = if enabled {
                    "已开启随 Windows 登录自启"
                } else {
                    "已关闭随 Windows 登录自启"
                };
                self.launch_status = Some(save_message(label, result));
            }
            Err(reason) => {
                self.launch_status = Some((format!("更新开机自启失败：{reason}"), Tone::Bad));
            }
        }
        cx.notify();
    }

    fn set_sidebar(&mut self, mode: SidebarMode, cx: &mut Context<Self>) {
        let mut config = self.services.config_snapshot();
        let result = config::apply_sidebar(self.services.config_path.as_deref(), &mut config, mode);
        self.services.store_config(&config);
        self.preference_status = Some(save_message("侧栏默认已更新", result));
        cx.emit(SettingsEvent::SidebarMode(mode));
        cx.notify();
    }

    fn set_auto_refresh(&mut self, mode: AutoRefresh, cx: &mut Context<Self>) {
        let mut config = self.services.config_snapshot();
        config.settings.auto_refresh = mode;
        let result = match self.services.config_path.as_deref() {
            Some(path) => config::save_to(path, &config),
            None => Err("无法定位配置文件".to_string()),
        };
        self.services.store_config(&config);
        let label = if mode == AutoRefresh::Off {
            "自动刷新已关闭".to_string()
        } else {
            format!("自动刷新已设为 {} 秒", mode.seconds())
        };
        self.preference_status = Some(save_message(&label, result));
        self.services.bump_refresh();
        cx.emit(SettingsEvent::AppearanceChanged);
        cx.notify();
    }

    fn export_usage(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.exporting {
            job.cancel();
            cx.notify();
            return;
        }
        let cancel = export_job(cx);
        self.exporting = Some(cancel.clone());
        self.export_status = None;
        let config = self.services.config_snapshot();
        let range = usage::Range::from_index(config.settings.usage_range.index());
        let path = config::usage_export_path(&config, &self.services.paths.instance_dir);
        let ledger = self.services.paths.usage_log.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    usage::export_usage_csv_with_cancel(
                        &ledger,
                        range,
                        chrono::Utc::now().timestamp_millis(),
                        &path,
                        &cancel,
                    )
                })
                .await;
            this.update(cx, |page, cx| {
                page.exporting = None;
                page.export_status = Some(match result {
                    Ok(message) => (message, Tone::Good),
                    Err(error) if error.is_cancelled() => (error.to_string(), Tone::Neutral),
                    Err(error) => (error.to_string(), Tone::Bad),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Persists the editable export directory. An empty field restores the default
    /// `<instance_dir>/exports`; an unusable path keeps the old directory and
    /// shows why instead of saving a path the export would later fail on.
    fn save_export_dir(&mut self, cx: &mut Context<Self>) {
        let text = self
            .export_dir_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let export_dir = (!text.is_empty()).then(|| PathBuf::from(&text));
        if let Some(dir) = &export_dir {
            if let Err(error) = std::fs::create_dir_all(dir) {
                self.export_status = Some((
                    format!("无法使用导出目录 {}：{error}", dir.display()),
                    Tone::Bad,
                ));
                cx.notify();
                return;
            }
        }
        let mut config = self.services.config_snapshot();
        let result = config::apply_export_dir(
            self.services.config_path.as_deref(),
            &mut config,
            export_dir.clone(),
        );
        self.services.store_config(&config);
        let label = match &export_dir {
            Some(dir) => format!("导出目录已设为 {}", dir.display()),
            None => "导出目录已恢复默认".to_string(),
        };
        self.export_status = Some(save_message(&label, result));
        cx.notify();
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.port_input_state.is_some() {
            return;
        }
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("7999")
                .default_value(self.port_input.clone())
        });
        let port_subscription =
            cx.subscribe_in(&port, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.port_input = input.read(cx).value().to_string();
                    cx.notify();
                }
            });
        let export_dir = self
            .services
            .config_snapshot()
            .settings
            .export_dir
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let export_dir_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空使用默认导出目录")
                .default_value(export_dir)
        });
        self.init_migration(window, cx);
        self.init_appearance(window, cx);
        self.port_input_state = Some(port);
        self.export_dir_input = Some(export_dir_input);
        self.subscriptions.push(port_subscription);
    }

    fn account_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = account::account_view(&self.saved, self.auth.as_ref());
        let saved = if matches!(self.saved, LoadOutcome::Missing) {
            "本机未保存账号".to_owned()
        } else {
            view.saved_account.clone()
        };
        let duo = self
            .auth
            .as_ref()
            .and_then(|read| match read {
                AuthRead::Status(status) => Some(notify::duo_waiting(status)),
                AuthRead::Unavailable(_) => None,
            })
            .unwrap_or(false);
        let tone = if duo { Tone::Neutral } else { view.state_tone };
        let unavailable = match &self.saved {
            LoadOutcome::Unusable(reason) => Some(reason.clone()),
            _ => None,
        };
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let session = h_flex()
            .min_w_0()
            .max_w_full()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .id("settings-account-state")
                            .test_support()
                            .aria_label(view.state_value.clone())
                            .child(
                                div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(theme::tone_color(tone, cx.theme())),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-account-state-label")
                            .test_support()
                            .aria_label(view.state_value.clone())
                            .text_sm()
                            .child(view.state_value.clone()),
                    )
                    .when(duo, |this| {
                        this.child(
                            div()
                                .id("settings-account-duo-wait")
                                .test_support()
                                .aria_label("正在完成 Duo 验证")
                                .text_sm()
                                .text_color(muted)
                                .child("正在完成 Duo 验证"),
                        )
                    }),
            )
            .when(view.can_continue_login, |this| {
                this.child(
                    Button::new("settings-account-on-demand")
                        .compact()
                        .label("按需登录")
                        .on_click(cx.listener(|this, _, _, cx| this.on_demand_login(cx))),
                )
            })
            .when(view.manual_takeover, |this| {
                this.child(
                    Button::new("settings-account-manual")
                        .compact()
                        .label("人工接管")
                        .on_click(cx.listener(|this, _, _, cx| this.manual_takeover(cx))),
                )
            });
        let stored = h_flex()
            .min_w_0()
            .max_w_full()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(
                v_flex()
                    .id("settings-account-saved")
                    .min_w_0()
                    .max_w_full()
                    .test_support()
                    .gap_1()
                    .when(matches!(self.saved, LoadOutcome::Loaded(_)), |row| {
                        row.child(div().text_xs().text_color(muted).child("本机已保存"))
                    })
                    .child(
                        div()
                            .id("settings-account-saved-value")
                            .test_support()
                            .aria_label(saved.clone())
                            .when(matches!(self.saved, LoadOutcome::Loaded(_)), |val| {
                                val.font_family(mono.clone())
                            })
                            .whitespace_normal()
                            .text_sm()
                            .child(saved),
                    )
                    .when_some(unavailable, |this, reason| {
                        this.child(
                            div()
                                .id("settings-credential-unavailable")
                                .test_support()
                                .aria_label(format!("凭据不可用：{reason}"))
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child(format!("凭据不可用：{reason}")),
                        )
                    }),
            )
            .when(view.can_clear, |this| {
                this.child(
                    Button::new("settings-account-clear")
                        .compact()
                        .label("清除")
                        .on_click(cx.listener(|this, _, _, cx| this.begin_clear(cx))),
                )
            });
        v_flex()
            .id("settings-account-card")
            .test_support()
            .aria_label("UM 账号")
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .child(setting_group_title("登录与恢复", cx))
            .child(setting_row_card(
                "settings-account-session-row",
                IconName::Globe,
                "当前会话",
                "本机网关当前的 UM 登录状态",
                session,
                cx,
            ))
            .when(!view.state_detail.is_empty(), |this| {
                this.child(
                    div()
                        .id("settings-account-state-detail")
                        .test_support()
                        .text_xs()
                        .text_color(muted)
                        .child(view.state_detail.clone()),
                )
            })
            .child(setting_row_card(
                "settings-account-storage-row",
                IconName::User,
                "UM 账号",
                "按需登录时使用本机保存的凭据",
                stored,
                cx,
            ))
            .when(self.clear_confirm, |this| {
                this.child(
                    h_flex()
                        .id("settings-account-clear-confirm")
                        .flex_wrap()
                        .test_support()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().warning)
                                .child("再次点击「确认清除」才会删除已保存的账号密码。"),
                        )
                        .child(
                            Button::new("settings-account-clear-confirm-button")
                                .danger()
                                .compact()
                                .label("确认清除")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_clear(window, cx)
                                })),
                        )
                        .child(
                            Button::new("settings-account-clear-cancel-button")
                                .ghost()
                                .compact()
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_clear(cx))),
                        ),
                )
            })
            .when_some(self.account_message.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-account-message")
                        .test_support()
                        .aria_label(message.clone())
                        .text_sm()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
    }

    fn gateway_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let switching = self.switching_port;
        // Import can finish on a different tab. Bind the label and the button
        // to the same confirmed address when this card becomes visible.
        let address = match self.sync_address_copy(cx) {
            Some(address) => address,
            None if switching => "切换中…",
            None if self.access.is_none() => "读取中…",
            None => "地址不可用",
        }
        .to_string();
        let access_status = self
            .access
            .as_ref()
            .filter(|view| view.tone != Tone::Good)
            .map(|view| {
                let message = if view.address_note.is_empty() {
                    view.status.clone()
                } else {
                    view.address_note.clone()
                };
                (message, view.tone)
            });
        let mono = cx.theme().mono_font_family.clone();

        v_flex()
            .id("settings-gateway-card")
            .test_support()
            .aria_label("本机网关")
            .w_full()
            .gap(px(6.))
            .child(setting_group_title("本机网关", cx))
            .child(setting_row_card(
                "settings-gateway-address-row",
                IconName::Globe,
                "模型 API 地址",
                "",
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .id("settings-gateway-address")
                            .test_support()
                            .aria_label(address.clone())
                            .font_family(mono.clone())
                            .text_xs()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().background.opacity(0.6))
                            .child(address.clone()),
                    )
                    .child(self.copy_address.clone())
                    .child(
                        Button::new("settings-access-config")
                            .compact()
                            .label("接入配置")
                            .on_click(cx.listener(|this, _, _, cx| this.open_access_modal(cx))),
                    ),
                cx,
            ))
            .when_some(access_status, |this, (status, tone)| {
                this.child(
                    div()
                        .id("settings-access-status")
                        .test_support()
                        .aria_label(status.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(tone, cx.theme()))
                        .child(status),
                )
            })
            .child(setting_row_card(
                "settings-port-row",
                IconName::Settings,
                "本机网关端口与审计",
                "切换前检查占用并等待当前请求结束。",
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .when_some(self.port_input_state.clone(), |this, input| {
                        this.child(
                            div().w(px(110.)).child(
                                Input::new(&input)
                                    .id("settings-port-input")
                                    .small()
                                    .aria_label("本机网关端口"),
                            ),
                        )
                    })
                    .child(
                        Button::new("settings-port-switch")
                            .primary()
                            .compact()
                            .label(if switching {
                                "切换中…"
                            } else {
                                "切换端口"
                            })
                            .disabled(switching)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.begin_port_switch(window, cx)
                            })),
                    )
                    .child(
                        Button::new("settings-port-audit")
                            .compact()
                            .label("端口审计")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_port_audit(window, cx)),
                            ),
                    ),
                cx,
            ))
            .when_some(self.port_progress_text.clone(), |this, text| {
                this.child(
                    div()
                        .id("settings-port-progress")
                        .test_support()
                        .aria_label(text.clone())
                        .px_2()
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child(text),
                )
            })
            .when_some(self.port_status.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-port-status")
                        .test_support()
                        .aria_label(message.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
            .child(self.limits_controls(cx))
    }

    fn general_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let launch = self.launch_enabled;
        let refresh = self.services.config_snapshot().settings.auto_refresh;
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("settings-general-card")
            .test_support()
            .w_full()
            .gap(px(6.))
            .child(setting_group_title("常规", cx))
            .child(
                div()
                    .id("settings-tray-guide")
                    .test_support()
                    .aria_label("关闭到系统托盘")
                    .text_sm()
                    .text_color(muted)
                    .child("关闭主窗口后网关继续运行。点击任务栏右下角或上箭头菜单中的程序图标可恢复窗口。"),
            )
            .child(setting_row_card(
                "settings-launch-row",
                IconName::LayoutDashboard,
                "随 Windows 登录自启",
                "",
                h_flex()
                    .gap_1()
                    .child(info_button(
                        "settings-launch-info",
                        "自启说明",
                        "仅写入当前用户的 Windows 启动项，无需管理员权限。",
                    ))
                    .child(
                        Switch::new("settings-launch-at-login")
                            .accessibility_label("随 Windows 登录自启")
                            .checked(launch.unwrap_or(false))
                            .disabled(launch.is_none())
                            .on_change(
                                cx.listener(|this, enabled, _, cx| this.set_launch(*enabled, cx)),
                            ),
                    ),
                cx,
            ))
            .when_some(self.launch_status.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-launch-status")
                        .test_support()
                        .aria_label(message.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
            .child(choice_row(
                "settings-auto-refresh",
                IconName::Info,
                "控制台自动刷新",
                "",
                [
                    (
                        "settings-auto-refresh-5",
                        "5 秒",
                        refresh == AutoRefresh::Five,
                    ),
                    (
                        "settings-auto-refresh-15",
                        "15 秒",
                        refresh == AutoRefresh::Fifteen,
                    ),
                    (
                        "settings-auto-refresh-30",
                        "30 秒",
                        refresh == AutoRefresh::Thirty,
                    ),
                    (
                        "settings-auto-refresh-60",
                        "60 秒",
                        refresh == AutoRefresh::Sixty,
                    ),
                    (
                        "settings-auto-refresh-off",
                        "关闭",
                        refresh == AutoRefresh::Off,
                    ),
                ],
                cx,
                |this, index, _, cx| {
                    let mode = match index {
                        1 => AutoRefresh::Fifteen,
                        2 => AutoRefresh::Thirty,
                        3 => AutoRefresh::Sixty,
                        4 => AutoRefresh::Off,
                        _ => AutoRefresh::Five,
                    };
                    this.set_auto_refresh(mode, cx);
                },
            ))
    }

    fn appearance_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.services.config_snapshot();
        let sidebar = config.settings.sidebar;
        let reduce = config.settings.reduce_transparency;

        v_flex()
            .id("settings-appearance-card")
            .test_support()
            .aria_label("外观")
            .w_full()
            .gap(px(6.))
            .child(self.color_settings(&config, cx))
            .child(setting_row_card(
                "settings-transparency-row",
                IconName::Eye,
                "降低透明",
                "用纯色背景提高文字对比度。",
                h_flex()
                    .gap_1()
                    .child(info_button(
                        "settings-transparency-info",
                        "降低透明说明",
                        "使用不透明背景。关闭后恢复所选材质。",
                    ))
                    .child(
                        Switch::new("settings-reduce-transparency")
                            .accessibility_label("降低透明")
                            .checked(reduce)
                            .on_change(cx.listener(|this, enabled, window, cx| {
                                this.update_look("透明度已更新", window, cx, |cfg| {
                                    cfg.settings.reduce_transparency = *enabled
                                })
                            })),
                    ),
                cx,
            ))
            .child(setting_group_title("布局与缩放", cx))
            .child(choice_row(
                "settings-sidebar",
                IconName::PanelLeftClose,
                "侧栏默认",
                "窄窗口自动收起。",
                [
                    (
                        "settings-sidebar-expanded",
                        "展开",
                        sidebar == SidebarMode::Expanded,
                    ),
                    (
                        "settings-sidebar-icons",
                        "仅图标",
                        sidebar == SidebarMode::IconsOnly,
                    ),
                ],
                cx,
                |this, index, _, cx| {
                    let mode = if index == 1 {
                        SidebarMode::IconsOnly
                    } else {
                        SidebarMode::Expanded
                    };
                    this.set_sidebar(mode, cx);
                },
            ))
            .child(choice_row(
                "settings-density",
                IconName::Settings,
                "信息密度",
                "紧凑模式可在一屏内显示更多内容。",
                [
                    ("density-standard", "标准", !config.settings.compact),
                    ("density-compact", "紧凑", config.settings.compact),
                ],
                cx,
                |this, index, _, cx| {
                    let mut cfg = this.services.config_snapshot();
                    cfg.settings.compact = index == 1;
                    this.preference_status = Some(save_message(
                        "信息密度已更新",
                        this.services.save_config(&cfg),
                    ));
                    cx.emit(SettingsEvent::AppearanceChanged);
                    cx.notify();
                },
            ))
            .child(choice_row(
                "settings-zoom",
                IconName::Settings,
                "界面缩放",
                "Ctrl 加减调整，Ctrl 0 还原。",
                [
                    ("zoom-90", "90%", 90),
                    ("zoom-100", "100%", 100),
                    ("zoom-110", "110%", 110),
                    ("zoom-125", "125%", 125),
                    ("zoom-150", "150%", 150),
                ]
                .map(|(id, label, v)| (id, label, v == config.settings.zoom.percent())),
                cx,
                |this, index, _, cx| {
                    let mut cfg = this.services.config_snapshot();
                    cfg.settings.zoom = config::Zoom::new(config::ZOOM_LEVELS[index]).unwrap();
                    this.preference_status = Some(save_message(
                        "界面缩放已更新",
                        this.services.save_config(&cfg),
                    ));
                    cx.emit(SettingsEvent::AppearanceChanged);
                    cx.notify();
                },
            ))
            .child(setting_group_title("背景", cx))
            .child(self.materials(&config, cx))
    }

    fn paths_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let mono = cx.theme().mono_font_family.clone();
        let instance_dir = self.services.paths.instance_dir.display().to_string();
        let config_path = self
            .services
            .config_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "不可用（无法定位配置文件）".to_string());
        v_flex()
            .w_full()
            .gap(px(6.))
            .child(setting_group_title("高级", cx))
            .child(self.migration_card(cx))
            .child(setting_row_card(
                "settings-data-paths-row",
                IconName::Folder,
                "本实例数据与配置路径",
                "",
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_2()
                    .font_family(mono)
                    .whitespace_normal()
                    .child(SelectableNotice::new(
                        "settings-data-instance-dir",
                        instance_dir,
                        foreground,
                    ))
                    .child(SelectableNotice::new(
                        "settings-data-config-path",
                        config_path,
                        muted,
                    )),
                cx,
            ))
    }

    fn data_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.services.config_snapshot();
        let directory = config::export_directory(&config, &self.services.paths.instance_dir);
        let range = usage::Range::from_index(config.settings.usage_range.index());

        v_flex()
            .id("settings-data-card")
            .test_support()
            .aria_label("数据与导出")
            .w_full()
            .gap(px(6.))
            .child(self.capture_controls(cx))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(setting_group_title("数据导出", cx))
                            .child(info_button(
                                "settings-export-path",
                                "查看当前导出目录",
                                directory.display().to_string(),
                            )),
                    )
                    .child(self.data_export_menu(range, cx)),
            )
            .child(setting_row_card(
                "settings-export-dir-row",
                IconName::File,
                "导出目录",
                "",
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .when_some(self.export_dir_input.clone(), |this, input| {
                        this.child(
                            div().w(px(220.)).child(
                                Input::new(&input)
                                    .id("settings-export-dir-input")
                                    .small()
                                    .aria_label("导出目录"),
                            ),
                        )
                    })
                    .child(
                        Button::new("settings-export-dir-save")
                            .compact()
                            .label("保存目录")
                            .on_click(cx.listener(|this, _, _, cx| this.save_export_dir(cx))),
                    ),
                cx,
            ))
            .when_some(self.export_status.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-export-status")
                        .test_support()
                        .aria_label(message.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
            .child(self.retention_controls(cx))
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        // The label and three previews have fixed minimum widths. Keep their
        // budget at small zoom and use the viewport, which stays put during a drag.
        let side_by_side = theme::metric(cx, 1080., 1080.).max(px(1080.));
        self.appearance.stack_colors = window.viewport_size().width < side_by_side;
        let access_modal = self.access_modal_open.then(|| {
            div()
                .id("settings-access-modal-overlay")
                .test_support()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui_kit::black().opacity(0.28))
                .child(
                    div()
                        .id("settings-access-modal-card")
                        .relative()
                        .w_full()
                        .max_w(px(720.))
                        .max_h(relative(0.92))
                        .overflow_y_scroll()
                        .rounded_lg()
                        .bg(cx.theme().background)
                        .p_4()
                        .child(div().text_lg().font_semibold().child("客户端接入配置"))
                        .child(self.access_modal.clone())
                        .child(
                            h_flex().justify_end().child(
                                Button::new("settings-access-modal-close")
                                    .compact()
                                    .label("关闭")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_access_modal(cx)),
                                    ),
                            ),
                        ),
                )
        });
        let port_audit = self.port_audit_open.then(|| {
            let rows = self.port_audit_rows.clone().unwrap_or_default();
            div()
                .id("settings-port-audit-overlay")
                .test_support()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui_kit::black().opacity(0.28))
                .child(
                    div()
                        .id("settings-port-audit-card")
                        .w_full()
                        .max_w(px(640.))
                        .max_h(relative(0.92))
                        .overflow_y_scroll()
                        .rounded_lg()
                        .bg(cx.theme().background)
                        .p_4()
                        .child(div().text_lg().font_semibold().child("端口审计"))
                        .child(port_audit_body(rows))
                        .child(
                            h_flex().justify_end().child(
                                Button::new("settings-port-audit-close")
                                    .compact()
                                    .label("关闭")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_port_audit(cx)),
                                    ),
                            ),
                        ),
                )
        });

        v_flex()
            .id("page-settings")
            .test_support()
            .aria_label("设置")
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .child(
                div()
                    .px_5()
                    .pt_4()
                    .pb_2()
                    .child(PageHeader::new("page-settings-header", "设置")),
            )
            .when_some(self.config_warning.as_ref(), |page, reason| {
                page.child(
                    div()
                        .id("settings-config-warning")
                        .test_support()
                        .aria_label(reason.clone())
                        .px_6()
                        .pb_2()
                        .text_sm()
                        .text_color(theme::tone_color(Tone::Warn, cx.theme()))
                        .child(reason.clone()),
                )
            })
            .child(self.settings_body(window, cx))
            .when_some(self.preference_status.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-preference-status")
                        .test_support()
                        .aria_label(message.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
            .when_some(access_modal, |this, modal| this.child(modal))
            .when_some(port_audit, |this, modal| this.child(modal))
    }
}

fn setting_group_title(title: &'static str, cx: &App) -> impl IntoElement {
    div()
        .px_1()
        .pb(px(2.))
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(title)
}

fn setting_label(
    icon: IconName,
    title: &'static str,
    subtitle: &'static str,
    cx: &App,
) -> gpui_kit::Div {
    h_flex()
        .flex_1()
        .min_w(px(180.))
        .max_w_full()
        .items_center()
        .gap_3()
        .child(
            Icon::from(icon)
                .size(px(18.))
                .text_color(cx.theme().muted_foreground)
                .flex_shrink_0(),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(cx.theme().foreground)
                        .child(title),
                )
                .when(!subtitle.is_empty(), |row| {
                    row.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(subtitle),
                    )
                }),
        )
}

fn setting_row_card(
    id: impl Into<gpui_kit::SharedString>,
    icon: IconName,
    title: &'static str,
    subtitle: &'static str,
    control: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    setting_card(id, icon, title, subtitle, control, false, cx)
}

fn setting_card(
    id: impl Into<gpui_kit::SharedString>,
    icon: IconName,
    title: &'static str,
    subtitle: &'static str,
    control: impl IntoElement,
    stacked: bool,
    cx: &App,
) -> impl IntoElement {
    let id = id.into();
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_3()
        .flex_wrap()
        .when(stacked, |row| {
            row.flex_col().flex_nowrap().items_start().gap_2()
        })
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .bg(theme::panel_surface(cx))
        .px_4()
        .py_3()
        .child(setting_label(icon, title, subtitle, cx).when(stacked, |label| label.flex_none()))
        .child(control)
}

fn choice_row<F, const N: usize>(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    subtitle: &'static str,
    choices: [(&'static str, &'static str, bool); N],
    cx: &mut Context<SettingsPage>,
    on_click: F,
) -> impl IntoElement
where
    F: Fn(&mut SettingsPage, usize, &mut Window, &mut Context<SettingsPage>) + Clone + 'static,
{
    let mut row = crate::app::components::segmented::Segmented::new(format!("{id}-row"));
    for (index, (choice_id, choice_label, selected)) in choices.into_iter().enumerate() {
        let on_click = on_click.clone();
        let button = Button::new(format!("{choice_id}-button"))
            .compact()
            .label(choice_label)
            .on_click(cx.listener(move |this, _, window, cx| on_click(this, index, window, cx)));
        row = row.item(choice_id, choice_label, selected, button);
    }
    setting_row_card(id, icon, label, subtitle, row, cx)
}

fn port_audit_body(rows: Vec<PortAuditRow>) -> impl IntoElement {
    let mut list = v_flex()
        .id("settings-port-audit-dialog")
        .test_support()
        .aria_label("端口审计")
        .w_full()
        .min_w_0()
        .gap_2();
    for row in rows {
        list = list.child(
            h_flex()
                .id(format!("settings-port-audit-row-{}", row.port))
                .test_support()
                .aria_label(format!(
                    "{} {} {} {}",
                    row.port,
                    row.label,
                    row.state.label(),
                    row.note
                ))
                .gap_3()
                .items_center()
                .child(div().text_sm().child(format!("127.0.0.1:{}", row.port)))
                .child(div().text_sm().child(row.label))
                .child(div().text_sm().child(row.state.label()))
                .when(!row.note.is_empty(), |this| {
                    this.child(div().text_xs().child(row.note))
                }),
        );
    }
    v_flex()
        .id("settings-port-audit")
        .test_support()
        .aria_label("端口审计")
        .w_full()
        .min_w_0()
        .gap_3()
        .child(
            div()
                .text_sm()
                .child("只检查已知回环端口；「本实例」不探测，避免把当前网关误报为占用。"),
        )
        .child(list)
}

#[cfg(test)]
mod port_callback_tests {
    use super::*;
    use crate::config::DesktopConfig;
    use crate::gateway::{GatewayStatus, InstancePaths, Ownership};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{size, AppContext, TestAppContext, VisualTestContext};

    #[gpui_kit::test]
    fn port_completion_keeps_same_instance_reads_and_invalidates_stale_ones(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let paths = InstancePaths::under(dir.path());
        let (from, to) = (41930, 41931);
        let status = GatewayStatus {
            state: GatewayState::Running {
                ownership: Ownership::Managed,
            },
            port: to,
            base_url: paths.base_url(to),
            supervision_log: paths.supervision_log.clone(),
        };
        let services = Arc::new(Services::new(
            paths,
            None,
            DesktopConfig::default(),
            LoadOutcome::Missing,
            Arc::new(Mutex::new(status.clone())),
            Arc::new(Mutex::new(None)),
        ));
        let generation = services.publish_gateway_status(status.clone());
        let page = cx.new(|cx| SettingsPage::new(cx, services.clone()));
        let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
            Root::new(page.clone(), w, cx)
        });
        let mut window = VisualTestContext::from_window(handle.into(), cx);
        window.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.find("page-settings").visible());
            w.click("settings-nav-gateway", cx);
            w.render_frame(cx);
            let view = access_info::parse_connection(&serde_json::json!({
                "base_url": format!("{}/v1", status.base_url), "port": to
            }))
            .unwrap();
            // The supervisor has published the new instance. A refresh can
            // finish either read before the port completion reaches the UI.
            for outcome in [
                PortSwitch::Switched { from, to },
                PortSwitch::Rejected {
                    from: to,
                    to: from,
                    reason: "端口冲突".into(),
                },
            ] {
                for (auth_pending, access_pending) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    page.update(cx, |p, cx| {
                        let snapshot = p.gateway_snapshot_key();
                        let instance = snapshot.identity.clone().expect("running instance");
                        p.auth_read = auth_pending.then_some((p.auth_generation, instance.clone()));
                        p.auth_synced_snapshot = (!auth_pending).then_some(snapshot.clone());
                        p.access_read = access_pending.then_some((p.access_generation, instance));
                        p.access_synced_snapshot = (!access_pending).then_some(snapshot);
                        p.switching_port = true;
                        if access_pending {
                            p.access = None;
                            p.copy_address.update(cx, |b, cx| b.set_text("", cx));
                        } else {
                            p.show_access(view.clone(), cx);
                        }
                        assert_eq!(p.copy_address.read(cx).text(), "");
                        assert_eq!(p.access.as_ref(), (!access_pending).then_some(&view));
                        let before = (p.auth_generation, p.access_generation);
                        p.finish_port_switch(
                            PortSwitchCompletion {
                                outcome: outcome.clone(),
                                publication: Some(GatewayPublication {
                                    generation,
                                    port: to,
                                }),
                            },
                            w,
                            cx,
                        );
                        assert_eq!(
                            (p.auth_generation, p.access_generation),
                            before,
                            "same-instance reads must not restart"
                        );
                        assert_eq!(p.auth_read.is_some(), auth_pending);
                        assert_eq!(p.access_read.is_some(), access_pending);
                        assert_eq!(p.access.as_ref(), (!access_pending).then_some(&view));
                        assert_eq!(
                            p.copy_address.read(cx).text(),
                            if access_pending { "" } else { &view.address }
                        );
                        assert!(!p.switching_port);
                    });
                    w.render_frame(cx);
                    assert!(w.find("settings-gateway-address").visible());
                    if !access_pending {
                        assert_eq!(
                            w.find("settings-gateway-address").label(),
                            Some(view.address.as_str())
                        );
                    }
                    let button = w.find("settings-gateway-copy-button");
                    assert!(button.visible());
                    assert_eq!(button.disabled(), access_pending.then_some(true));
                }
            }
            // A new instance at the same port must not inherit either value.
            // There is no control file in this fixture, so refresh stops before IO.
            page.update(cx, |p, cx| {
                p.show_access(view, cx);
                let current = services.publish_gateway_status(status);
                let before = (p.auth_generation, p.access_generation);
                p.finish_port_switch(
                    PortSwitchCompletion {
                        outcome: PortSwitch::Switched { from, to },
                        publication: Some(GatewayPublication {
                            generation: current,
                            port: to,
                        }),
                    },
                    w,
                    cx,
                );
                assert_ne!(p.auth_generation, before.0);
                assert_ne!(p.access_generation, before.1);
                assert!(!p
                    .access
                    .as_ref()
                    .is_some_and(|value| value.address_available));
                assert_eq!(p.copy_address.read(cx).text(), "");
            });
            w.render_frame(cx);
            assert_eq!(
                w.find("settings-gateway-copy-button").disabled(),
                Some(true)
            );
        });
    }
}
