//! The settings page (#175): UM account, local gateway, appearance/refresh and
//! data/export.
//!
//! Every write is explicit: the account form saves or clears only on a click,
//! clearing needs a second confirmation, and a port switch waits for the target
//! port and the in-flight requests before changing the saved port. Reads go
//! through the injected [`SettingsSources`], so the GPUI window tests never touch
//! a live gateway or the real startup registry.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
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
use crate::account::{
    self, AccountForm, AuthAdmin, AuthRead, Credentials, HttpAuthAdmin, LoadOutcome, PasswordInput,
};
use crate::app::components::{
    access_modal::{AccessModal, ConnectivityProbe, HttpConnectivityProbe},
    page_header::PageHeader,
    section_card::SectionCard,
};
use crate::app::notify;
use crate::app::services::Services;
use crate::app::theme;
use crate::app::{SettingsEvent, SettingsFocus};
use crate::clipboard;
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
        let current = self.services.port.load(Ordering::SeqCst);
        let mut guard = self
            .services
            .supervisor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(supervisor) = guard.as_mut() else {
            return PortSwitch::Rejected {
                from: current,
                to: new_port,
                reason: "本机网关监督不可用，无法切换端口".to_string(),
            };
        };
        let services = Arc::clone(&self.services);
        let outcome = supervisor.switch_port_with_progress(
            new_port,
            &mut |port| {
                let mut config = services.config_snapshot();
                config.model_api_port = port;
                services.save_config(&config)
            },
            progress,
            &|| false,
        );
        *self
            .services
            .gateway
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = supervisor.status();
        outcome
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
    }
}

fn save_message(applied: &str, result: Result<(), String>) -> (String, Tone) {
    match result {
        Ok(()) => (applied.to_string(), Tone::Good),
        Err(error) => (error, Tone::Bad),
    }
}

pub struct SettingsPage {
    services: Arc<Services>,
    sources: SettingsSources,
    focus: SettingsFocus,
    started: bool,
    saved: LoadOutcome,
    auth: Option<AuthRead>,
    reading_auth: bool,
    form: AccountForm,
    last_saved_account: Option<String>,
    account_message: Option<(String, Tone)>,
    account_busy: bool,
    clear_confirm: bool,
    access: Option<AccessInfoView>,
    copy_status: Option<(String, Tone)>,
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
    appearance_status: Option<(String, Tone)>,
    exporting: bool,
    export_status: Option<(String, Tone)>,
    account_input: Option<Entity<InputState>>,
    password_input: Option<Entity<InputState>>,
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
        let saved_account = match &saved {
            LoadOutcome::Loaded(credentials) => Some(credentials.account.clone()),
            _ => None,
        };
        let form = AccountForm::new(saved_account.as_deref());
        let port = services.port.load(Ordering::SeqCst);
        let access_modal = cx.new(|cx| {
            AccessModal::new(cx, services.clone(), Arc::clone(&sources.connectivity))
                .with_inline(true)
        });
        Self {
            services,
            sources,
            focus: SettingsFocus::None,
            started: false,
            saved,
            auth: None,
            reading_auth: false,
            form,
            last_saved_account: saved_account,
            account_message: None,
            account_busy: false,
            clear_confirm: false,
            access: None,
            copy_status: None,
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
            appearance_status: None,
            exporting: false,
            export_status: None,
            account_input: None,
            password_input: None,
            port_input_state: None,
            export_dir_input: None,
            subscriptions: Vec::new(),
            access_modal,
        }
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub fn focus_account(&mut self, cx: &mut Context<Self>) {
        self.focus = SettingsFocus::Account;
        cx.notify();
    }

    pub fn focus(&self) -> SettingsFocus {
        self.focus
    }

    pub fn account_form(&self) -> &AccountForm {
        &self.form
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

    pub fn account_conflict(&self) -> bool {
        let saved = match &self.saved {
            LoadOutcome::Loaded(credentials) => Some(credentials.account.trim()),
            _ => None,
        };
        let form = self.form.account().trim();
        saved.is_some_and(|saved| !form.is_empty() && form != saved)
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
        self.reload_saved(cx);
        self.refresh_auth(cx);
        self.refresh_access(cx);
        self.refresh_launch(cx);
    }

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.refresh_auth(cx);
        self.refresh_access(cx);
        cx.notify();
    }

    fn credentials_path(&self) -> PathBuf {
        account::credentials_path(&self.services.paths.app_data)
    }

    fn reload_saved(&mut self, cx: &mut Context<Self>) {
        let outcome = account::load_from(&self.credentials_path());
        let saved_account = match &outcome {
            LoadOutcome::Loaded(credentials) => Some(credentials.account.clone()),
            _ => None,
        };
        let form_account = self.form.account().trim().to_string();
        let prefill = form_account.is_empty()
            || self.last_saved_account.as_deref() == Some(form_account.as_str())
            || saved_account.as_deref() == Some(form_account.as_str());
        if prefill {
            match &saved_account {
                Some(account) => self.form.set_account(account),
                None => self.form.set_account(""),
            }
        }
        self.last_saved_account = saved_account;
        self.services.set_credentials(outcome.clone());
        self.saved = outcome;
        cx.notify();
    }

    fn refresh_auth(&mut self, cx: &mut Context<Self>) {
        if self.reading_auth {
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.auth = Some(AuthRead::Unavailable(reason));
                cx.notify();
                return;
            }
        };
        self.reading_auth = true;
        let base = self.services.base_url();
        let auth = Arc::clone(&self.sources.auth);
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move { auth.read_status(&base, &token) })
                .await;
            this.update(cx, |page, cx| {
                page.auth = Some(match read {
                    Ok(status) => AuthRead::Status(status),
                    Err(reason) => AuthRead::Unavailable(reason),
                });
                page.reading_auth = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh_access(&mut self, cx: &mut Context<Self>) {
        let port = self.services.port.load(Ordering::SeqCst);
        let running = self.services.gateway_running();
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.access = Some(access_info::access_failure(reason, running, port));
                cx.notify();
                return;
            }
        };
        let base = self.services.base_url();
        let reader = Arc::clone(&self.sources.access_info);
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(
                    async move { access_info::read_access_info(&*reader, &base, &token) },
                )
                .await;
            this.update(cx, |page, cx| {
                page.access = Some(match read {
                    Ok(view) => view,
                    Err(reason) => access_info::access_failure(reason, running, port),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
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

    fn save_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.account_busy {
            return;
        }
        let credentials = match self.form.validate() {
            Ok(credentials) => credentials,
            Err(error) => {
                self.account_message = Some((error.message().to_string(), Tone::Bad));
                cx.notify();
                return;
            }
        };
        let path = self.credentials_path();
        match account::save_to(&path, &credentials) {
            Ok(()) => {
                self.saved = LoadOutcome::Loaded(credentials.clone());
                self.last_saved_account = Some(credentials.account.clone());
                self.form.set_password("");
                if let Some(input) = &self.password_input {
                    input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                }
                self.services
                    .set_credentials(LoadOutcome::Loaded(credentials.clone()));
                self.account_message = Some((
                    "账号密码已保存，正在应用到本机网关…".to_string(),
                    Tone::Good,
                ));
                self.apply_credentials(Some(credentials), cx);
            }
            Err(error) => {
                self.account_message = Some((format!("保存失败：{error}"), Tone::Bad));
            }
        }
        cx.notify();
    }

    fn apply_credentials(&mut self, credentials: Option<Credentials>, cx: &mut Context<Self>) {
        let services = Arc::clone(&self.services);
        let applied = if credentials.is_some() {
            "账号密码已保存"
        } else {
            "已清除已保存的账号密码"
        };
        cx.spawn(async move |this, cx| {
            let restarted = cx
                .background_spawn(async move {
                    let mut guard = services
                        .supervisor
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let supervisor = guard.as_mut()?;
                    supervisor.set_credentials(credentials);
                    Some(supervisor.restart(StopReason::CredentialsChanged))
                })
                .await;
            this.update(cx, |page, cx| {
                match restarted {
                    None => {
                        page.account_message =
                            Some((format!("{applied}；本机网关监督不可用"), Tone::Warn));
                    }
                    Some(status) => {
                        *page
                            .services
                            .gateway
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = status.clone();
                        let running = matches!(status.state, GatewayState::Running { .. });
                        page.account_message = Some((
                            if running {
                                format!("{applied}；本机网关已重启")
                            } else {
                                format!("{applied}；网关重启失败：{}", status.state.detail())
                            },
                            if running { Tone::Good } else { Tone::Bad },
                        ));
                        page.refresh_auth(cx);
                        page.refresh_access(cx);
                    }
                }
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

    fn confirm_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_confirm = false;
        match account::clear(&self.credentials_path()) {
            Ok(cleared) => {
                self.saved = LoadOutcome::Missing;
                self.last_saved_account = None;
                self.form = AccountForm::new(None);
                if let Some(input) = &self.account_input {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                if let Some(input) = &self.password_input {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                self.services.set_credentials(LoadOutcome::Missing);
                self.account_message = Some((
                    if cleared {
                        "已清除已保存的账号密码".to_string()
                    } else {
                        "没有已保存的账号密码".to_string()
                    },
                    if cleared { Tone::Good } else { Tone::Warn },
                ));
                self.apply_credentials(None, cx);
            }
            Err(error) => {
                self.account_message = Some((format!("清除失败：{error}"), Tone::Bad));
            }
        }
        cx.notify();
    }

    fn on_demand_login(&mut self, cx: &mut Context<Self>) {
        if self.account_busy {
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.account_message = Some((format!("无法按需登录：{reason}"), Tone::Bad));
                cx.notify();
                return;
            }
        };
        let status = match &self.auth {
            Some(AuthRead::Status(status)) => Some(status.clone()),
            _ => None,
        };
        let base = self.services.base_url();
        let auth = Arc::clone(&self.sources.auth);
        self.account_busy = true;
        self.account_message = Some(("正在核验当前凭据…".to_string(), Tone::Warn));
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    account::on_demand_login(&*auth, &base, &token, status.as_ref())
                })
                .await;
            this.update(cx, |page, cx| {
                page.account_busy = false;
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
        if self.account_busy {
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.account_message = Some((format!("无法打开可见登录窗口：{reason}"), Tone::Bad));
                cx.notify();
                return;
            }
        };
        let base = self.services.base_url();
        let auth = Arc::clone(&self.sources.auth);
        self.account_busy = true;
        self.account_message = Some(("正在打开可见登录窗口…".to_string(), Tone::Warn));
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move { auth.start_visible_login(&base, &token) })
                .await;
            this.update(cx, |page, cx| {
                page.account_busy = false;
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

    fn toggle_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form.toggle_password_visible();
        let masked = self.form.password_input_type() == PasswordInput::Masked;
        if let Some(input) = &self.password_input {
            input.update(cx, |input, cx| input.set_masked(masked, window, cx));
        }
        cx.notify();
    }

    fn copy_address(&mut self, cx: &mut Context<Self>) {
        let address = self
            .access
            .as_ref()
            .map(|view| view.address.clone())
            .unwrap_or_else(|| self.services.base_url());
        self.copy_status = Some(match clipboard::write_in_app(&address, cx) {
            Ok(()) => ("地址已复制".to_string(), Tone::Good),
            Err(error) => (format!("复制失败：{error}"), Tone::Bad),
        });
        cx.notify();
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
            let outcome = cx
                .background_spawn(async move {
                    let slot = Arc::clone(&progress);
                    let mut callback = move |step| {
                        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(step);
                    };
                    backend.switch_port(port, &mut callback)
                })
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |page, cx| page.finish_port_switch(outcome, window, cx))
                    .ok();
            });
        })
        .detach();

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

    fn finish_port_switch(
        &mut self,
        outcome: PortSwitch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switching_port = false;
        self.port_progress_text = None;
        *self
            .port_progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        if let PortSwitch::Switched { to, .. } = &outcome {
            self.services.set_port(*to);
            self.port_input = to.to_string();
            if let Some(input) = &self.port_input_state {
                input.update(cx, |input, cx| {
                    input.set_value(to.to_string(), window, cx);
                });
            }
            self.services.bump_refresh();
            self.refresh_access(cx);
        }
        self.port_status = Some(switch_message(&outcome));
        cx.notify();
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

    fn set_theme(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let mut config = self.services.config_snapshot();
        let result = config::apply_theme(self.services.config_path.as_deref(), &mut config, mode);
        self.services.store_config(&config);
        theme::apply_theme_mode(mode, Some(window), cx);
        if config.settings.accent == AccentMode::System {
            theme::apply_accent_mode(config.settings.accent, Some(window), cx);
        }
        self.appearance_status = Some(save_message("主题已切换", result));
        cx.emit(SettingsEvent::AppearanceChanged);
        cx.notify();
    }

    fn set_accent(&mut self, mode: AccentMode, window: &mut Window, cx: &mut Context<Self>) {
        let mut config = self.services.config_snapshot();
        let result = config::apply_accent(self.services.config_path.as_deref(), &mut config, mode);
        self.services.store_config(&config);
        theme::apply_accent_mode(mode, Some(window), cx);
        self.appearance_status = Some(save_message("强调色已切换", result));
        cx.emit(SettingsEvent::AppearanceChanged);
        cx.notify();
    }

    fn set_reduce_transparency(
        &mut self,
        reduce: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut config = self.services.config_snapshot();
        let result = config::apply_reduce_transparency(
            self.services.config_path.as_deref(),
            &mut config,
            reduce,
        );
        self.services.store_config(&config);
        window.set_background_appearance(theme::window_background(reduce));
        self.appearance_status = Some(save_message("透明度设置已更新", result));
        cx.emit(SettingsEvent::AppearanceChanged);
        cx.notify();
    }

    fn set_sidebar(&mut self, mode: SidebarMode, cx: &mut Context<Self>) {
        let mut config = self.services.config_snapshot();
        let result = config::apply_sidebar(self.services.config_path.as_deref(), &mut config, mode);
        self.services.store_config(&config);
        self.appearance_status = Some(save_message("侧栏默认已更新", result));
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
        self.appearance_status = Some(save_message(&label, result));
        self.services.bump_refresh();
        cx.emit(SettingsEvent::AppearanceChanged);
        cx.notify();
    }

    fn export_usage(&mut self, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        self.exporting = true;
        self.export_status = Some(("正在导出用量…".to_string(), Tone::Warn));
        let config = self.services.config_snapshot();
        let range = usage::Range::from_index(config.settings.usage_range.index());
        let path = config::usage_export_path(&config, &self.services.paths.instance_dir);
        let ledger = self.services.paths.usage_log.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    usage::export_usage_csv(
                        &ledger,
                        range,
                        chrono::Utc::now().timestamp_millis(),
                        &path,
                    )
                })
                .await;
            this.update(cx, |page, cx| {
                page.exporting = false;
                page.export_status = Some(match result {
                    Ok(message) => (message, Tone::Good),
                    Err(error) => (error, Tone::Bad),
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
        if self.account_input.is_some() {
            return;
        }
        let account = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("UM 账号")
                .default_value(self.form.account().to_string())
        });
        let account_subscription = cx.subscribe_in(
            &account,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let account = input.read(cx).value().to_string();
                    this.form.set_account(&account);
                    cx.notify();
                }
            },
        );
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("UM 密码")
                .masked(true)
        });
        let password_subscription = cx.subscribe_in(
            &password,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let password = input.read(cx).value().to_string();
                    this.form.set_password(&password);
                }
            },
        );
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
        self.account_input = Some(account);
        self.password_input = Some(password);
        self.port_input_state = Some(port);
        self.export_dir_input = Some(export_dir_input);
        self.subscriptions.push(account_subscription);
        self.subscriptions.push(password_subscription);
        self.subscriptions.push(port_subscription);
    }

    fn account_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = account::account_view(&self.saved, self.auth.as_ref());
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
        let conflict = self.account_conflict();
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let account_input = self.account_input.clone();
        let password_input = self.password_input.clone();
        let password_visible = self.form.password_visible();

        SectionCard::new("settings-account-card", "UM 账号")
            .description("凭据只保存在本机；密码打开时为空并遮挡。")
            .child(
                v_flex()
                    .id("settings-account-saved")
                    .test_support()
                    .gap_1()
                    .child(div().text_xs().text_color(muted).child("已保存账号"))
                    .child(
                        div()
                            .id("settings-account-saved-value")
                            .test_support()
                            .aria_label(view.saved_account.clone())
                            .font_family(mono.clone())
                            .text_sm()
                            .child(view.saved_account.clone()),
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
                    })
                    .when(!view.saved_detail.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(view.saved_detail.clone()),
                        )
                    }),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("settings-account-state")
                            .test_support()
                            .aria_label(view.state_value.clone())
                            .child(div().size(px(8.)).rounded_full().bg(theme::tone_color(tone, cx.theme()))),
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
            .when_some(account_input, |this, input| {
                this.child(
                    div().child(
                        Input::new(&input)
                            .id("settings-account-input")
                            .small()
                            .aria_label("UM 账号"),
                    ),
                )
            })
            .when_some(password_input, |this, input| {
                this.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&input)
                                    .id("settings-password-input")
                                    .small()
                                    .aria_label("UM 密码"),
                            ),
                        )
                        .child(
                            Button::new("settings-password-toggle")
                                .ghost()
                                .compact()
                                .label(if password_visible { "隐藏密码" } else { "显示密码" })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_password(window, cx)
                                })),
                        ),
                )
            })
            .when(conflict, |this| {
                this.child(
                    div()
                        .id("settings-account-conflict")
                        .test_support()
                        .aria_label("表单账号与已保存账号不一致")
                        .text_sm()
                        .text_color(cx.theme().warning)
                        .child("表单账号与已保存账号不一致：自动补填已暂停，请确认要使用的账号后再保存。"),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("settings-account-save")
                            .primary()
                            .compact()
                            .label("保存账号密码")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_credentials(window, cx)
                            })),
                    )
                    .when(view.can_clear, |this| {
                        this.child(
                            Button::new("settings-account-clear")
                                .compact()
                                .label("清除")
                                .on_click(cx.listener(|this, _, _, cx| this.begin_clear(cx))),
                        )
                    })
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
                    }),
            )
            .when(self.clear_confirm, |this| {
                this.child(
                    h_flex()
                        .id("settings-account-clear-confirm")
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
        let address = self
            .access
            .as_ref()
            .map(|view| view.address.clone())
            .filter(|address| !address.is_empty())
            .unwrap_or_else(|| self.services.base_url());
        let access_status = self
            .access
            .as_ref()
            .map(|view| (view.status.clone(), view.tone));
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let launch = self.launch_enabled;
        let switching = self.switching_port;
        let copy_status = self.copy_status.clone();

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
                "本机模型客户端使用的回环地址与接入配置入口。",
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
                    .child(
                        Button::new("settings-gateway-copy")
                            .compact()
                            .label("复制")
                            .on_click(cx.listener(|this, _, _, cx| this.copy_address(cx))),
                    )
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
            .when_some(copy_status.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-gateway-copy-status")
                        .test_support()
                        .aria_label(message.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
            .child(setting_row_card(
                "settings-port-row",
                IconName::Settings,
                "本机网关端口与审计",
                "切换前检查端口占用并等待在途请求自然结束。",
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
            .child(setting_row_card(
                "settings-launch-row",
                IconName::LayoutDashboard,
                "随 Windows 登录自启",
                "只写入当前用户的 Run 注册表项，不需要管理员权限。",
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(if launch.unwrap_or(false) { "开" } else { "关" }),
                    )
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
    }

    fn appearance_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.services.config_snapshot();
        let muted = cx.theme().muted_foreground;
        let theme = config.theme;
        let accent = config.settings.accent;
        let sidebar = config.settings.sidebar;
        let refresh = config.settings.auto_refresh;
        let reduce = config.settings.reduce_transparency;

        v_flex()
            .id("settings-appearance-card")
            .test_support()
            .aria_label("外观与刷新")
            .w_full()
            .gap(px(6.))
            .child(setting_group_title("外观与刷新", cx))
            .child(choice_row("settings-density",IconName::Settings,"信息密度","调整卡片与区块间距。",[
                ("density-standard","标准",!config.settings.compact),("density-compact","紧凑",config.settings.compact)
            ],cx,|this,index,_,cx|{
                let mut cfg=this.services.config_snapshot();cfg.settings.compact=index==1;
                this.appearance_status=Some(save_message("信息密度已更新",this.services.save_config(&cfg)));
                cx.emit(SettingsEvent::AppearanceChanged);cx.notify();
            }))
            .child(choice_row("settings-zoom",IconName::Settings,"界面缩放","Ctrl 加减调整，Ctrl 0 还原。",[
                ("zoom-90","90%",90),("zoom-100","100%",100),("zoom-110","110%",110),("zoom-125","125%",125),("zoom-150","150%",150)
            ].map(|(id,label,v)|(id,label,v==config.settings.zoom.percent())),cx,|this,index,_,cx|{
                let mut cfg=this.services.config_snapshot();
                cfg.settings.zoom=config::Zoom::new(config::ZOOM_LEVELS[index]).unwrap();
                this.appearance_status=Some(save_message("界面缩放已更新",this.services.save_config(&cfg)));
                cx.emit(SettingsEvent::AppearanceChanged);cx.notify();
            }))
            .child(choice_row(
                "settings-theme",
                IconName::Moon,
                "控制台主题",
                "跟随系统自动切换浅色与深色，或手动固定。",
                [
                    (
                        "settings-theme-system",
                        "跟随系统",
                        theme == ThemeMode::System,
                    ),
                    ("settings-theme-light", "浅色", theme == ThemeMode::Light),
                    ("settings-theme-dark", "深色", theme == ThemeMode::Dark),
                ],
                cx,
                |this, index, window, cx| {
                    let mode = match index {
                        1 => ThemeMode::Light,
                        2 => ThemeMode::Dark,
                        _ => ThemeMode::System,
                    };
                    this.set_theme(mode, window, cx);
                },
            ))
            .child(choice_row(
                "settings-accent",
                IconName::Palette,
                "强调色",
                "使用统一钴蓝强调色，或读取 Windows 系统强调色。",
                [
                    (
                        "settings-accent-unified",
                        "统一克制色",
                        accent == AccentMode::Unified,
                    ),
                    (
                        "settings-accent-system",
                        "跟随 Windows",
                        accent == AccentMode::System,
                    ),
                ],
                cx,
                |this, index, window, cx| {
                    let mode = if index == 1 {
                        AccentMode::System
                    } else {
                        AccentMode::Unified
                    };
                    this.set_accent(mode, window, cx);
                },
            ))
            .child(setting_row_card(
                "settings-transparency-row",
                IconName::Eye,
                "降低透明",
                "开启后关闭 Windows 11 Mica 云母材质，使用纯色背景。",
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(if reduce { "开" } else { "关" }),
                    )
                    .child(
                        Switch::new("settings-reduce-transparency")
                            .accessibility_label("降低透明")
                            .checked(reduce)
                            .on_change(cx.listener(|this, enabled, window, cx| {
                                this.set_reduce_transparency(*enabled, window, cx)
                            })),
                    ),
                cx,
            ))
            .child(choice_row(
                "settings-sidebar",
                IconName::PanelLeftClose,
                "侧栏默认",
                "窗口够宽时的默认侧栏展开方式，窄窗会自动收起。",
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
                "settings-auto-refresh",
                IconName::Info,
                "控制台自动刷新",
                "总览状态与用量的自动拉取周期，也可在底栏快捷切换。",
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
            .when_some(self.appearance_status.as_ref(), |this, (message, tone)| {
                this.child(
                    div()
                        .id("settings-appearance-status")
                        .test_support()
                        .aria_label(message.clone())
                        .px_2()
                        .text_xs()
                        .text_color(theme::tone_color(*tone, cx.theme()))
                        .child(message.clone()),
                )
            })
    }

    fn data_card(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let config = self.services.config_snapshot();
        let muted = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        let instance_dir = self.services.paths.instance_dir.display().to_string();
        let config_path = self
            .services
            .config_path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "不可用（无法定位配置文件）".to_string());
        let export_path = config::usage_export_path(&config, &self.services.paths.instance_dir);
        let exporting = self.exporting;

        v_flex()
            .id("settings-data-card")
            .test_support()
            .aria_label("数据与导出")
            .w_full()
            .gap(px(6.))
            .child(setting_group_title("数据与导出", cx))
            .child(setting_row_card(
                "settings-data-paths-row",
                IconName::Folder,
                "本实例数据与配置路径",
                "桌面版独立的本地账本、日志与配置位置。",
                v_flex()
                    .items_end()
                    .gap(px(2.))
                    .child(
                        div()
                            .id("settings-data-instance-dir")
                            .test_support()
                            .aria_label(instance_dir.clone())
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(cx.theme().foreground)
                            .child(instance_dir),
                    )
                    .child(
                        div()
                            .id("settings-data-config-path")
                            .test_support()
                            .aria_label(config_path.clone())
                            .font_family(mono.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(config_path),
                    ),
                cx,
            ))
            .child(setting_row_card(
                "settings-export-dir-row",
                IconName::File,
                "用量 CSV 导出目录",
                "留空使用默认导出目录；点击右侧立即导出当前用量 CSV。",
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
                    )
                    .child(
                        Button::new("settings-export-usage")
                            .primary()
                            .compact()
                            .label(if exporting {
                                "正在导出…"
                            } else {
                                "导出用量 CSV"
                            })
                            .disabled(exporting)
                            .on_click(cx.listener(|this, _, _, cx| this.export_usage(cx))),
                    ),
                cx,
            ))
            .child(
                div()
                    .px_2()
                    .font_family(mono)
                    .text_xs()
                    .text_color(muted)
                    .child(format!("当前导出目标：{}", export_path.display())),
            )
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
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let account_card = self.account_card(cx);
        let gateway_card = self.gateway_card(cx);
        let appearance_card = self.appearance_card(cx);
        let data_card = self.data_card(cx);
        let description = if self.focus == SettingsFocus::Account {
            Some("已定位到 UM 账号。")
        } else {
            None
        };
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
                div().px_5().pt_4().pb_2().child({
                    let header = PageHeader::new("page-settings-header", "设置");
                    match description {
                        Some(text) => header.description(text),
                        None => header,
                    }
                }),
            )
            .child(
                div()
                    .id("page-settings-scroll")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px_5()
                    .pb_5()
                    .pt_2()
                    .flex()
                    .flex_col()
                    .gap_5()
                    .child(account_card)
                    .child(gateway_card)
                    .child(appearance_card)
                    .child(data_card)
                    .child(setting_group_title("关于", cx))
                    .child(div().id("settings-about-version").test_support()
                        .aria_label(concat!("版本 ",env!("CARGO_PKG_VERSION")))
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(concat!("AI 网关控制台 v",env!("CARGO_PKG_VERSION")))) ,
            )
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

fn setting_row_card(
    id: &'static str,
    icon: IconName,
    title: &'static str,
    subtitle: &'static str,
    control: impl IntoElement,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .min_w_0()
        .items_center()
        .justify_between()
        .gap_4()
        .flex_wrap()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().secondary)
        .px_4()
        .py_3()
        .child(
            h_flex()
                .flex_1()
                .min_w(px(200.))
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
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(subtitle),
                        ),
                ),
        )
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
    let mut row = h_flex()
        .id(format!("{id}-row"))
        .test_support()
        .gap(px(2.))
        .p(px(2.))
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background.opacity(0.65))
        .flex_wrap();
    for (index, (choice_id, choice_label, selected)) in choices.into_iter().enumerate() {
        let mut button = Button::new(format!("{choice_id}-button"))
            .compact()
            .label(choice_label);
        button = if selected {
            button.primary()
        } else {
            button.ghost()
        };
        let on_click = on_click.clone();
        row = row.child(
            div()
                .id(choice_id)
                .test_support()
                .aria_label(choice_label)
                .child(button.on_click(cx.listener(move |this, _, window, cx| {
                    on_click(this, index, window, cx)
                }))),
        );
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
