//! The GPUI console shell: six pages, the two-group sidebar and the app-wide
//! services. Later tickets replace the placeholder page bodies only.

pub mod components;
mod evidence;
mod gateway_poll;
mod login;
pub mod notify;
pub mod pages;
pub mod services;
pub mod shell;
mod status;
pub mod theme;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, AnyView, AnyWindowHandle, App, Context, IntoElement, ParentElement, Render, Styled,
    Subscription, Window,
};

use crate::account::{AuthState, AuthStatus};
use crate::config::{self, RequestResult, SidebarMode, TimeRange};
use crate::shell::{ShellAction, ShellEvent, ShellState};
use pages::{HelpPage, LogsPage, ModelsPage, OverviewPage, Page, RequestsPage, SettingsPage};
use services::{GatewayInstanceIdentity, Services};
use shell::{RailMotion, Sidebar};

/// A request-page preset used by the overview failure signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestPreset {
    pub result: RequestResult,
    pub range: TimeRange,
}

/// One appearance change the settings page made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEvent {
    ViewUpdate,
    /// The saved default rail mode changed.
    SidebarMode(SidebarMode),
    /// A theme, accent or transparency change needs a shell re-render.
    AppearanceChanged,
    Imported {
        requests: bool,
        history: bool,
    },
    RecordsCleared(crate::retention::RetentionCategory),
}

pub struct ConsoleApp {
    services: Arc<Services>,
    page: Page,
    login: Option<login::Dialog>,
    paused_login: Option<login::Dialog>,
    login_result: Option<String>,
    // None only while the initial local session is being checked.
    account_state: Option<AuthState>,
    // Once a private status read has settled, public health can no longer
    // replace it, even if the private read could not confirm a session.
    auth_polled: bool,
    pub(super) auth_status: Option<AuthStatus>,
    auth_instance: Option<GatewayInstanceIdentity>,
    login_generation: u64,
    account_menu: bool,
    account_focus: gpui_kit::FocusHandle,
    page_changed: Option<std::time::Instant>,
    rail: RailMotion,
    rail_width: f32,
    rail_grab: Option<f32>,
    dismissed_login_round: Option<u64>,
    sidebar_collapsed: bool,
    popup: Option<status::Popup>,
    save_error: Option<String>,
    tray_error: Option<String>,
    update_notice: Option<&'static str>,
    trail: Vec<evidence::Visit>,
    pages: Vec<AnyView>,
    _overview: gpui_kit::Entity<OverviewPage>,
    logs: gpui_kit::Entity<LogsPage>,
    requests: gpui_kit::Entity<RequestsPage>,
    settings: gpui_kit::Entity<SettingsPage>,
    notifications: notify::NotificationTracker,
    models: gpui_kit::Entity<ModelsPage>,
    upstream_failures: u8,
    gateway_failed: bool,

    last_failed_request: Option<String>,
    monitoring_since: i64,
    shell: ShellState,
    window_handle: Option<AnyWindowHandle>,
    #[cfg(windows)]
    tray: Option<crate::tray::Tray>,
    _subscriptions: Vec<Subscription>,
}

impl ConsoleApp {
    /// 更新回退或清理失败时，仍需立即启动网关、允许用户继续使用应用。
    pub fn show_update_notice(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.update_notice = Some(text);
        cx.notify();
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        let config = services.config_snapshot();
        theme::apply_appearance(&config, window, cx);
        // GPUI Kit 在应用视图构造完成后才挂载 Root。清除组件默认的不透明底色，
        // 由 console-root 单独绘制一层材质，浮窗、卡片和对话框保留各自背景。
        window.defer(cx, |window, cx| {
            if let Some(root) = window.root::<gpui_kit::base::Root>().flatten() {
                root.update(cx, |root, cx| {
                    root.style().background = Some(gpui_kit::transparent_black().into());
                    cx.notify();
                });
            }
        });

        let overview = cx.new(|cx| OverviewPage::new(cx, services.clone()));
        let requests = cx.new(|cx| RequestsPage::new(cx, services.clone()));
        let logs = cx.new(|cx| LogsPage::new(cx, services.clone()));
        let models = cx.new(|cx| ModelsPage::new(cx, services.clone()));
        let settings_page = cx.new(|cx| SettingsPage::new(cx, services.clone()));
        let help = cx.new(|cx| HelpPage::new(cx, services.clone()));
        settings_page.update(cx, |s, _| s.bind_models(&models));

        let pages: Vec<AnyView> = vec![
            overview.clone().into(),
            requests.clone().into(),
            logs.clone().into(),
            models.clone().into(),
            settings_page.clone().into(),
            help.clone().into(),
        ];

        let sidebar_collapsed = config.settings.sidebar == crate::config::SidebarMode::IconsOnly;
        let account_state = match services
            .gateway
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
        {
            crate::gateway::GatewayState::Starting
            | crate::gateway::GatewayState::Running { .. } => None,
            crate::gateway::GatewayState::Stopped => Some(AuthState::NeedsLogin),
            _ => Some(AuthState::Unknown),
        };
        let mut app = Self {
            login: None,
            paused_login: None,
            login_result: None,
            account_state,
            auth_polled: false,
            auth_status: None,
            auth_instance: None,
            login_generation: 0,
            account_menu: false,
            account_focus: cx.focus_handle(),
            services,
            page: Page::Overview,
            page_changed: None,
            rail: RailMotion::new(!sidebar_collapsed),
            rail_width: theme::SIDEBAR_EXPANDED_WIDTH,
            rail_grab: None,
            dismissed_login_round: None,
            sidebar_collapsed,
            popup: None,
            save_error: None,
            tray_error: None,
            update_notice: None,
            trail: Vec::new(),
            pages,
            _overview: overview.clone(),
            logs: logs.clone(),
            requests: requests.clone(),
            settings: settings_page.clone(),
            notifications: notify::NotificationTracker::new(),
            models: models.clone(),
            upstream_failures: 0,
            gateway_failed: false,
            last_failed_request: None,
            monitoring_since: chrono::Utc::now().timestamp_millis(),
            shell: ShellState::new(),
            window_handle: Some(window.window_handle()),
            #[cfg(windows)]
            tray: None,
            _subscriptions: Vec::new(),
        };

        app._subscriptions
            .push(cx.observe(&overview, |_, _, cx| cx.notify()));
        let first = crate::account::intro_visible(
            config.intro_dismissed,
            &app.services.credentials.lock().unwrap(),
        );
        if first {
            app.open_login(true, window, cx);
        }
        let configure = cx.subscribe_in(
            &overview,
            window,
            |this, _, event: &pages::overview::PageEvent, window, cx| match event {
                pages::overview::PageEvent::InitialAuth(state) => {
                    // The first current overview can settle the sidebar before the
                    // notification poll. A foreground login or later poll owns it after that.
                    // An untouched first-run prompt can be skipped at any time.
                    // Its presence alone does not make the health answer stale.
                    if this.login.as_ref().is_none_or(login::Dialog::is_idle_intro)
                        && !this.auth_polled
                        && this.auth_status.is_none()
                        && matches!(this.account_state, None | Some(AuthState::Unknown))
                    {
                        this.account_state = Some(*state);
                        this.auth_instance = this.services.gateway_instance_identity();
                        cx.notify();
                    }
                }
                pages::overview::PageEvent::AccountChanged => {
                    this.paused_login = None;
                    this.dismissed_login_round = None;
                    this.login_generation = this.login_generation.wrapping_add(1);
                    this.auth_status = None;
                    this.auth_instance = None;
                    this.account_state = Some(AuthState::Valid);
                    this.login_result = Some("已切换到核验通过的新账号".into());
                    this.settings.update(cx, |page, cx| page.refresh_now(cx));
                    cx.notify();
                }
                pages::overview::PageEvent::SignedOut => {
                    this.paused_login = None;
                    this.dismissed_login_round = None;
                    this.login_generation = this.login_generation.wrapping_add(1);
                    this.auth_status = None;
                    this.auth_instance = None;
                    this.account_state = Some(AuthState::NeedsLogin);
                    this.account_menu = false;
                    this.login_result = Some("已退出本实例的 UM 登录".into());
                    this.settings.update(cx, |page, cx| page.refresh_now(cx));
                    cx.notify();
                }
                pages::overview::PageEvent::ConfigureAccount => {
                    this.open_login(false, window, cx);
                }
                pages::overview::PageEvent::OpenLogin(login) => {
                    this.open_evidence(
                        evidence::Target::Login {
                            round: login.round,
                            key: Some(login.key.clone()),
                        },
                        window,
                        cx,
                    );
                }
                pages::overview::PageEvent::OpenRequests(preset) => {
                    this.navigate_to_requests(Some(*preset), window, cx);
                }
            },
        );
        app._subscriptions.push(configure);
        app._subscriptions
            .push(cx.observe(&models, |this, models, cx| {
                let issues = models.read(cx).recent_issues();
                this._overview
                    .update(cx, |page, cx| page.update_model_issues(issues, cx));
            }));
        app._subscriptions
            .push(evidence::connect(&requests, window, cx));
        app._subscriptions
            .push(evidence::connect(&logs, window, cx));
        app._subscriptions
            .push(evidence::connect(&models, window, cx));

        app._subscriptions
            .push(cx.observe(&settings_page, |_, _, cx| cx.notify()));
        let settings_events = cx.subscribe_in(
            &settings_page,
            window,
            |this, _, event: &SettingsEvent, window, cx| {
                if matches!(event, SettingsEvent::ViewUpdate) {
                    this.set_page_inner(Page::Settings, cx);
                    return;
                }
                if let SettingsEvent::Imported { requests, history } = *event {
                    this.requests
                        .update(cx, |page, cx| page.apply_import(requests, cx));
                    if history {
                        this.logs.update(cx, |page, cx| page.apply_import(cx));
                    }
                }
                if let SettingsEvent::RecordsCleared(category) = *event {
                    use crate::retention::RetentionCategory::*;
                    if category != ModelTestHistory {
                        this.trail.clear();
                    }
                    match category {
                        ModelTestHistory => this
                            .models
                            .update(cx, |page, cx| page.reload_test_history(cx)),
                        RuntimeLogs | LoginRounds => {
                            this.logs
                                .update(cx, |page, cx| page.discard_records(category, cx));
                            if category == RuntimeLogs {
                                this.requests.update(cx, |page, cx| page.close_detail(cx));
                            }
                            this._overview.update(cx, |page, cx| page.refresh_now(cx));
                        }
                        UsageLedger | RequestMetadata | ContentCapture => {
                            this.requests.update(cx, |page, cx| {
                                page.close_detail(cx);
                                if category != ContentCapture {
                                    page.refresh_now(cx);
                                }
                            });
                            if category != ContentCapture {
                                this._overview.update(cx, |page, cx| page.refresh_now(cx));
                            }
                        }
                    }
                    cx.notify();
                    return;
                }
                this.rail_grab = None;
                theme::apply_metrics(&this.services.config_snapshot(), window, cx);
                if let SettingsEvent::SidebarMode(mode) = event {
                    this.sidebar_collapsed = *mode == SidebarMode::IconsOnly;
                    let effective = shell::effective_collapsed(
                        this.sidebar_collapsed,
                        window.viewport_size().width,
                    );
                    this.rail.cancel(!effective);
                } else if !theme::motion_enabled(cx) {
                    let effective = shell::effective_collapsed(
                        this.sidebar_collapsed,
                        window.viewport_size().width,
                    );
                    this.rail.cancel(!effective);
                }
                cx.notify();
            },
        );
        app._subscriptions.push(settings_events);
        app._subscriptions
            .push(cx.observe_keystrokes(|this, event, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.alt && key.key == "left" && this.login.is_none() {
                    this.return_to_origin(cx);
                    return;
                }
                if !key.modifiers.control || key.modifiers.alt || key.modifiers.platform {
                    return;
                }
                let mut cfg = this.services.config_snapshot();
                cfg.settings.zoom = match key.key.as_str() {
                    "=" | "+" | "add" => cfg.settings.zoom.step(1),
                    "-" | "subtract" => cfg.settings.zoom.step(-1),
                    "0" => Default::default(),
                    _ => return,
                };
                theme::apply_metrics(&cfg, window, cx);
                this.persist_preferences(cfg, cx);
            }));

        let weak = cx.entity().downgrade();
        let appearance = window.observe_window_appearance(move |window, cx| {
            if let Some(this) = weak.upgrade() {
                this.update(cx, |this, cx| {
                    let config = this.services.config_snapshot();
                    if config.theme == crate::config::ThemeMode::System
                        || config.settings.accent == crate::config::AccentMode::System
                    {
                        theme::apply_appearance(&config, window, cx);
                    }
                });
            }
        });
        app._subscriptions.push(appearance);
        app._subscriptions
            .push(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.conceal_password(window, cx);
                    if this.rail_grab.take().is_some() {
                        cx.notify();
                    }
                }
            }));

        overview.update(cx, |page, cx| page.start(cx));
        app.requests.update(cx, |page, cx| page.start(cx));
        logs.update(cx, |page, cx| page.start(cx));
        models.update(cx, |page, cx| page.start(cx));
        app.settings.update(cx, |page, cx| page.start(cx));
        help.update(cx, |page, cx| page.start(cx));
        app.register_notification_actions(cx);
        app.start_notifications(cx);

        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(this) = weak.upgrade() {
                this.update(cx, |this, cx| {
                    this.handle_shell_event(ShellEvent::CloseRequested, window, cx);
                });
            }
            false
        });

        app
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub fn page(&self) -> Page {
        self.page
    }

    pub fn set_page(&mut self, page: Page, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_page_inner(page, cx);
    }

    fn set_page_inner(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            self.page_changed = Some(std::time::Instant::now());
        }
        self.hide_request_body(cx);
        self.trail.clear();
        if page == Page::Logs {
            self.logs.update(cx, |logs, cx| logs.refresh_now(cx));
        }
        self.page = page;
        match page {
            Page::Overview => self._overview.update(cx, |v, cx| v.sync_source(cx)),
            Page::Requests => self.requests.update(cx, |v, cx| v.sync_source(cx)),
            _ => (),
        }
        self.services.bump_refresh();
        // The settings page is constructed before the supervised gateway has
        // created its control token. Re-read on every navigation so its account
        // and access rows reflect the current gateway instead of the first-open
        // "token missing / gateway not running" snapshot.
        if page == Page::Settings {
            self.settings.update(cx, |page, cx| page.refresh_now(cx));
        }
        cx.notify();
    }

    pub fn navigate(&mut self, page: Page, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_page_inner(page, cx);
    }

    pub fn requests_preset(&self, cx: &App) -> Option<RequestPreset> {
        self.trail
            .last()
            .and_then(|v| v.preset)
            .or_else(|| self.requests.read(cx).preset())
    }

    /// Refreshes the overview at a fixed epoch; the overview page test uses a
    /// Beijing noon so the read cannot straddle midnight.
    pub fn refresh_overview_at(&mut self, now: i64, cx: &mut Context<Self>) {
        self._overview
            .update(cx, |page, cx| page.refresh_at(now, cx));
    }

    pub fn navigate_to_requests(
        &mut self,
        preset: Option<RequestPreset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(preset) = preset {
            self.open_evidence(evidence::Target::Group(preset), window, cx);
        } else {
            self.set_page(Page::Requests, window, cx);
        }
    }

    pub fn toggle_sidebar(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_sidebar_inner(cx);
    }

    fn toggle_sidebar_inner(&mut self, cx: &mut Context<Self>) {
        let mut config = self.services.config_snapshot();
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.rail
            .begin(!self.sidebar_collapsed, std::time::Instant::now());
        config.settings.sidebar = if self.sidebar_collapsed {
            SidebarMode::IconsOnly
        } else {
            SidebarMode::Expanded
        };
        self.persist_preferences(config, cx);
    }

    fn persist_preferences(&mut self, config: config::DesktopConfig, cx: &mut Context<Self>) {
        self.save_error = self.services.save_config(&config).err();
        self.settings.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    pub fn effective_collapsed(&self, window: &Window) -> bool {
        shell::effective_collapsed(self.sidebar_collapsed, window.viewport_size().width)
    }

    /// Applies one shell event to the window/tray state machine. Kept pure so
    /// the GPUI window test can verify the event-to-action mapping without a
    /// native tray.
    pub fn shell_action(&mut self, event: ShellEvent) -> ShellAction {
        self.shell.apply(event)
    }

    pub fn shell_state(&self) -> &ShellState {
        &self.shell
    }

    /// Applies the page-refresh pause that belongs to one shell action.
    pub fn apply_shell_pause(&mut self, action: ShellAction) {
        match action {
            ShellAction::HideWindow => self.services.set_paused(true),
            ShellAction::ShowWindow | ShellAction::MinimizeToTaskbar => {
                self.services.set_paused(false)
            }
            ShellAction::KeepWindow | ShellAction::Quit => {}
        }
    }

    /// The close/show/quit side effects for one shell event.
    pub fn handle_shell_event(
        &mut self,
        event: ShellEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ShellAction {
        if matches!(event, ShellEvent::TrayQuit) {
            self.request_quit(_window, cx);
            return ShellAction::Quit;
        }
        if event == ShellEvent::CloseRequested {
            self.conceal_password(_window, cx);
        }
        // A hidden window must have a working way back, even if Explorer
        // disappeared between the last health update and this click.
        let event = if event == ShellEvent::CloseRequested && !self.tray_ready() {
            ShellEvent::TrayUnavailable
        } else {
            event
        };
        let action = self.shell_action(event);
        self.apply_shell_pause(action);
        match action {
            ShellAction::HideWindow => {
                self.hide_request_body(cx);
                self.tray_error = None;
                native_window_visibility(_window, false);
                let mut config = self.services.config_snapshot();
                if !config.tray_hint_seen {
                    let show = config.take_tray_hint();
                    if let Err(reason) = self.services.save_config(&config) {
                        self.save_error = Some(format!("托盘提示偏好保存失败：{reason}"));
                    }
                    if show {
                        cx.show_system_notification(
                            notify::Notification {
                                tag: "tray-guide",
                                title: "程序已在系统托盘中继续运行".into(),
                                body: "点击任务栏右下角或上箭头菜单中的程序图标可恢复窗口。".into(),
                            }
                            .system(),
                        );
                    }
                }
                cx.notify();
            }
            ShellAction::ShowWindow => {
                cx.activate(true);
                native_window_visibility(_window, true);
            }
            ShellAction::KeepWindow | ShellAction::MinimizeToTaskbar => {
                if action == ShellAction::MinimizeToTaskbar {
                    #[cfg(windows)]
                    if let Some(hwnd) = crate::instance::native_handle(_window) {
                        use windows::Win32::UI::WindowsAndMessaging::{
                            ShowWindow, SW_SHOWMINNOACTIVE,
                        };
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
                        }
                    }
                }
                self.tray_error = Some("系统托盘不可用，已保留任务栏窗口。".into());
                cx.notify();
            }
            ShellAction::Quit => self.request_quit(_window, cx),
        }
        action
    }

    fn tray_ready(&self) -> bool {
        #[cfg(windows)]
        {
            self.tray.as_ref().is_some_and(crate::tray::Tray::ensure)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.read(cx).installation_pending() {
            self.handle_shell_event(ShellEvent::TrayShow, window, cx);
            window.activate_window();
            return;
        }
        if self.shell.quitting() {
            return;
        }
        self._overview.update(cx, |page, cx| {
            page.protect(pages::overview::Operation::Quit, window, cx)
        });
    }

    /// Posts one auth notification when the hidden window needs the operator.
    ///
    /// The tracker keeps the same state from posting twice. A routine automatic
    /// re-login returns `None`, so only a manual takeover or a Duo wait reaches
    /// the Windows notification center.
    pub fn handle_auth_notification(
        &mut self,
        auth: &AuthStatus,
        paused: bool,
        cx: &mut Context<Self>,
    ) -> Option<notify::Notification> {
        let instance = self.services.gateway_instance_identity();
        self.handle_auth_notification_for_instance(auth, instance.as_ref(), paused, cx)
    }

    fn handle_auth_notification_for_instance(
        &mut self,
        auth: &AuthStatus,
        instance: Option<&GatewayInstanceIdentity>,
        paused: bool,
        cx: &mut Context<Self>,
    ) -> Option<notify::Notification> {
        if let Some(instance) = instance {
            if self.services.gateway_instance_identity().as_ref() != Some(instance) {
                self.clear_auth_if_from_instance(Some(instance), cx);
                return None;
            }
        }
        let current_instance = instance
            .cloned()
            .or_else(|| self.services.gateway_instance_identity());
        let same_instance = match (self.auth_instance.as_ref(), current_instance.as_ref()) {
            (Some(old), Some(current)) => old.same_instance(current),
            (None, None) => true,
            _ => false,
        };
        let recovered = same_instance
            && self
                .auth_status
                .as_ref()
                .is_some_and(|old| old.state == crate::account::AuthState::LoggingIn)
            && auth.state == crate::account::AuthState::Valid;
        if recovered && paused {
            self.post_notice("auth_restored", "UM 已自动恢复", "登录核验通过", cx);
        }
        self.auth_polled = true;
        self.auth_status = Some(auth.clone());
        self.auth_instance = current_instance.clone();
        self.account_state = Some(auth.state);
        if auth.state != AuthState::Valid {
            self.account_menu = false;
        }
        if let Some(instance) = current_instance.as_ref() {
            self.settings
                .update(cx, |page, cx| page.accept_status(auth, instance, cx));
        }
        cx.notify();
        let notification = self.notifications.update_for_instance(
            auth,
            current_instance
                .as_ref()
                .map(GatewayInstanceIdentity::binding),
            paused,
        )?;
        let kind = match notification.tag {
            "um-desktop-duo-wait" => "duo",
            "um-password" => "password",
            _ => "manual",
        };
        if !self
            .services
            .config_snapshot()
            .settings
            .notifications
            .allows(kind)
        {
            return None;
        }
        let mut system = notification.system();
        if kind != "password" {
            if let Some(round) = auth.round {
                system.tag = format!("{}:{round}", notification.tag).into();
            }
        }
        cx.show_system_notification(system);
        Some(notification)
    }

    fn clear_auth_if_from_instance(
        &mut self,
        source: Option<&GatewayInstanceIdentity>,
        cx: &mut Context<Self>,
    ) {
        let current_instance = self.services.gateway_instance_identity();
        let current_target_failed = match (source, current_instance.as_ref()) {
            (Some(source), Some(current)) => source.same_instance(current),
            _ => false,
        };
        let same_instance = match (self.auth_instance.as_ref(), source) {
            (Some(current), Some(source)) => current.same_instance(source),
            // 初次启动时网关尚未运行，保留引导状态。只有确实存在先前
            // 的认证信息时，失败才会将它变成未知。
            (None, None) => self.auth_status.is_some(),
            (Some(_), None) => current_instance.is_none(),
            _ => false,
        };
        if same_instance || current_target_failed {
            self.auth_status = None;
            self.auth_polled = true;
            self.account_state = Some(AuthState::Unknown);
            self.account_menu = false;
            self.auth_instance = None;
            cx.notify();
        }
    }

    #[cfg(windows)]
    fn update_tray_status(
        &mut self,
        auth: Option<&AuthStatus>,
        health: Option<&serde_json::Value>,
        cx: &App,
    ) {
        if let Some(tray) = &mut self.tray {
            tray.update_status(
                self.services
                    .port
                    .load(std::sync::atomic::Ordering::Acquire),
                self.services.gateway_running(),
                auth,
                health,
                &self.settings.read(cx).capture_tooltip(),
            );
        }
    }

    /// Share one status snapshot between the shell, settings and tray.
    fn start_notifications(&mut self, cx: &mut Context<Self>) {
        let services = Arc::clone(&self.services);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let Some(entity) = this.upgrade() else {
                break;
            };

            entity.update(cx, |app, cx| {
                app.settings.update(cx, |page, cx| {
                    page.observe_cleanup(cx);
                    page.reconcile_capture(cx);
                })
            });
            let owned = Arc::clone(&services);
            let recovered = cx
                .background_spawn(async move {
                    let Ok(mut guard) = owned.supervisor.try_lock() else {
                        return false;
                    };
                    let enabled = !owned.config_snapshot().settings.disable_recovery;
                    if let Some(status) = guard.as_mut().and_then(|sup| sup.monitor_exit(enabled)) {
                        let restored =
                            matches!(status.state, crate::gateway::GatewayState::Running { .. });
                        owned.publish_gateway_status(status);
                        return restored;
                    }
                    false
                })
                .await;
            if recovered {
                entity.update(cx, |app, cx| {
                    app.post_notice("gateway_restored", "本机网关已恢复", "本实例已重新启动", cx)
                });
            }
            let generation = entity.update(cx, |app, _| app.login_generation);
            let check_failures = services
                .config_snapshot()
                .settings
                .notifications
                .allows("request_failed");
            let read_services = Arc::clone(&services);
            let read = cx
                .background_spawn(async move { gateway_poll::read(&read_services, check_failures) })
                .await;
            let _ = entity.update(cx, |app, cx| {
                if app.login_generation != generation {
                    return;
                }
                let target = gateway_poll::current_target(&services, &read).cloned();
                let auth = target.as_ref().and_then(|_| read.auth.as_ref());
                let health = target.as_ref().and_then(|_| read.health.as_ref());
                // A foreground login owns its own form and messages. The tray
                // still needs current status when that form is hidden.
                #[cfg(windows)]
                app.update_tray_status(auth.and_then(|read| read.as_ref().ok()), health, cx);
                if app.login.is_some() {
                    return;
                }
                app.observe_service(health, read.failure, cx);
                match (target.as_ref(), auth) {
                    (Some(target), Some(Ok(status))) => {
                        app.handle_auth_notification_for_instance(
                            status,
                            Some(target.identity()),
                            services.paused(),
                            cx,
                        );
                    }
                    (None, _) | (_, Some(Err(_))) | (_, None) => {
                        let source = target
                            .as_ref()
                            .map(|target| target.identity().clone())
                            .or_else(|| read.source.clone());
                        app.clear_auth_if_from_instance(source.as_ref(), cx);
                    }
                }
            });
        })
        .detach();
    }

    #[cfg(windows)]
    pub fn attach_tray(
        &mut self,
        tray: Result<crate::tray::Tray, String>,
        silent: bool,
        cx: &mut Context<Self>,
    ) {
        if silent && tray.is_ok() {
            self.shell_action(ShellEvent::CloseRequested);
            self.services.set_paused(true);
        }
        match tray {
            Ok(tray) => self.tray = Some(tray),
            Err(reason) => {
                self.tray_error = Some(format!("系统托盘不可用：{reason}"));
                cx.notify();
            }
        }
        self.poll_tray(cx);
    }

    #[cfg(windows)]
    fn poll_tray(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        // HWND_MESSAGE does not receive TaskbarCreated. Probe the icon here,
        // independently of network reads, including while a login dialog is open.
        let mut last_check = std::time::Instant::now();
        cx.spawn(async move |_, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let Some(this) = weak.upgrade() else {
                break;
            };
            let quitting = this.update(cx, |this, _| this.shell.quitting());
            if quitting {
                this.update(cx, |this, _| {
                    drop(this.tray.take());
                });
                break;
            }
            if last_check.elapsed() >= Duration::from_secs(5) {
                last_check = std::time::Instant::now();
                let fallback = this.update(cx, |app, cx| {
                    if app.tray.is_none() {
                        app.tray = crate::tray::install().ok();
                    }
                    if app.tray_ready() {
                        if app.tray_error.take().is_some() {
                            cx.notify();
                        }
                        None
                    } else if !app.shell.visible() || app.tray_error.is_none() {
                        app.window_handle
                    } else {
                        None
                    }
                });
                if let Some(window) = fallback {
                    let _ = window.update(cx, |_, window, cx| {
                        this.update(cx, |app, cx| {
                            app.handle_shell_event(ShellEvent::TrayUnavailable, window, cx);
                        });
                    });
                }
            }
            let flag = this.update(cx, |this, _| {
                this.tray
                    .as_ref()
                    .and_then(|tray| tray.pump(this.services.gateway_running()))
            });
            let Some(flag) = flag else {
                continue;
            };
            let Some(window) = this.update(cx, |this, _| this.window_handle) else {
                continue;
            };
            let _ = window.update(cx, |_, window, cx| match flag {
                crate::tray::SHOW => {
                    cx.activate(true);
                    native_window_visibility(window, true);
                    window.activate_window();
                    this.update(cx, |this, _| {
                        this.shell_action(ShellEvent::TrayShow);
                        this.services.set_paused(false);
                    });
                }
                crate::tray::COPY | crate::tray::COPY_V1 => {
                    this.update(cx, |app, cx| {
                        let mut url = app.services.base_url();
                        if flag == crate::tray::COPY_V1 {
                            url.push_str("/v1");
                        }
                        if let Err(reason) = crate::clipboard::write_in_app(&url, cx) {
                            app.handle_shell_event(ShellEvent::TrayShow, window, cx);
                            app.login_result = Some(format!("复制失败：{reason}"));
                            cx.notify();
                        }
                    });
                }
                crate::tray::START
                | crate::tray::STOP
                | crate::tray::RESTART
                | crate::tray::SETTINGS
                | crate::tray::LOGIN => {
                    this.update(cx, |app, cx| {
                        use crate::maintenance::Action;
                        app.handle_shell_event(ShellEvent::TrayShow, window, cx);
                        window.activate_window();
                        if app.settings.read(cx).installation_pending() {
                            return;
                        }
                        match flag {
                            crate::tray::SETTINGS => app.set_page_inner(Page::Settings, cx),
                            crate::tray::LOGIN => app.open_recovery(window, cx),
                            _ => {
                                app.set_page_inner(Page::Overview, cx);
                                let action = match flag {
                                    crate::tray::START => Action::Start,
                                    crate::tray::STOP => Action::Stop,
                                    _ => Action::Restart,
                                };
                                app._overview
                                    .update(cx, |page, cx| page.tray_action(action, window, cx));
                            }
                        }
                    });
                }
                crate::tray::QUIT => {
                    this.update(cx, |this, cx| this.request_quit(window, cx));
                }
                _ => {}
            });
        })
        .detach();
    }
}

/// GPUI's Windows platform `hide()` is a no-op; the native window still has to
/// be hidden for the tray to own the app while it keeps serving.
#[cfg(windows)]
fn native_window_visibility(window: &Window, visible: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
    };

    let Some(hwnd) = crate::instance::native_handle(window) else {
        return;
    };
    unsafe {
        let mode = if !visible {
            SW_HIDE
        } else if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, mode);
        if visible {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(not(windows))]
fn native_window_visibility(_window: &Window, _visible: bool) {}

impl Render for ConsoleApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.effective_collapsed(window);
        let forced = shell::effective_collapsed(false, window.viewport_size().width);
        if collapsed {
            self.rail_grab = None;
        }
        let min_width = f32::from(theme::metric(cx, 160., 160.));
        let min_max_width = f32::from(theme::metric(cx, 180., 180.));
        let max_cap = f32::from(theme::metric(cx, 256., 256.));
        let max_width =
            (f32::from(window.viewport_size().width) - 620.).clamp(min_max_width, max_cap);
        let rail_width = self.rail_width.clamp(min_width, max_width);
        let opacity = theme::progress(self.page_changed, 150, window, cx);
        let expanded = !collapsed;
        let eased = if self.rail.is_animating()
            && !forced
            && self.rail_grab.is_none()
            && theme::motion_enabled(cx)
        {
            Some(theme::progress(
                self.rail.started(),
                shell::RAIL_TRANSITION_MS,
                window,
                cx,
            ))
        } else {
            None
        };
        let rail = self.rail.frame(expanded, eased);
        let rail_edge =
            shell::rail_width_at(shell::sidebar_width(true), gpui_kit::px(rail_width), rail);
        let config = self.services.config_snapshot();
        let surface = theme::shell_surface(&config, cx);
        let weak = cx.entity().downgrade();
        let on_toggle = move |_window: &mut Window, cx: &mut App| {
            if forced {
                return;
            }
            if let Some(this) = weak.upgrade() {
                this.update(cx, |this, cx| this.toggle_sidebar_inner(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_close = move |window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |app, cx| {
                app.handle_shell_event(ShellEvent::CloseRequested, window, cx);
            });
        };
        let weak = cx.entity().downgrade();
        let on_select = move |page: Page, _window: &mut Window, cx: &mut App| {
            if let Some(this) = weak.upgrade() {
                this.update(cx, |this, cx| this.set_page_inner(page, cx));
            }
        };

        v_flex()
            .id("console-root")
            .on_mouse_down(
                gpui_kit::MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
                cx.listener(|app, _, _, cx| {
                    if app.login.is_none() {
                        app.return_to_origin(cx);
                    }
                }),
            )
            .relative()
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(surface)
            .when(self.rail_grab.is_some(), |root| {
                root.cursor(gpui_kit::CursorStyle::ResizeLeftRight)
            })
            .child(shell::render_title_bar(
                gpui_kit::transparent_black(),
                window.is_maximized(),
                on_close,
                cx,
            ))
            .when_some(self.tray_error.as_ref(), |root, message| {
                root.child(
                    h_flex()
                        .id("tray-unavailable")
                        .test_support()
                        .aria_label(message.clone())
                        .px_3()
                        .py_1()
                        .gap_2()
                        .flex_wrap()
                        .child(div().text_sm().child(message.clone()))
                        .child(
                            gpui_kit::component::button::Button::new("tray-fallback-quit")
                                .compact()
                                .label("退出并停止网关")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.request_quit(window, cx)
                                    }),
                                ),
                        ),
                )
            })
            // A modal may block the page but must not cover the native controls
            // or hide the only explanation when the tray cannot be restored.
            .child(
                v_flex()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .children(pages::SettingsPage::update_banner(
                        &self.settings,
                        self.page == Page::Settings,
                        cx,
                    ))
                    .when_some(self.update_notice, |root, message| {
                        root.child(
                            h_flex()
                                .id("update-restored-notice")
                                .test_support()
                                .aria_label(message)
                                .w_full()
                                .flex_shrink_0()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .child(div().flex_1().min_w_0().text_sm().child(message))
                                .child(
                                    gpui_kit::component::button::Button::new(
                                        "dismiss-update-notice",
                                    )
                                    .compact()
                                    .label("知道了")
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.update_notice = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                    })
                    .children(pages::SettingsPage::capture_banner(&self.settings, cx))
                    .children(self.login_banner(cx))
                    .when(!self.trail.is_empty(), |root| {
                        root.child(
                            h_flex().px_3().child(
                                gpui_kit::component::button::Button::new("evidence-back")
                                    .label("返回")
                                    .on_click(
                                        cx.listener(|app, _, _, cx| app.return_to_origin(cx)),
                                    ),
                            ),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .items_stretch()
                            .relative()
                            .child(
                                Sidebar::new(self.page, collapsed, gpui_kit::transparent_black())
                                    .expansion(rail)
                                    .expanded_width(rail_width)
                                    .when(!forced, |sidebar| sidebar.on_toggle(on_toggle))
                                    .on_select(on_select)
                                    .account(self.account_entry(collapsed, cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .relative()
                                    .opacity(opacity)
                                    .child(
                                        self.trail.last().map(|v| v.view.clone()).unwrap_or_else(
                                            || self.pages[self.page.index()].clone(),
                                        ),
                                    ),
                            )
                            .when(!collapsed, |row| {
                                row.child(shell::resize::grip(
                                    rail_edge,
                                    min_width,
                                    max_width,
                                    self.rail_grab.is_some(),
                                    cx,
                                ))
                            }),
                    )
                    .child(self.status_bar(config.settings.auto_refresh, window, cx))
                    .children(self.status_popup(cx))
                    .when_some(self.login_result.as_ref(), |root, msg| {
                        root.child(
                            h_flex()
                                .gap_2()
                                .px_3()
                                .child(
                                    div()
                                        .id("login-result")
                                        .test_support()
                                        .aria_label(msg.clone())
                                        .text_sm()
                                        .child(msg.clone()),
                                )
                                .child(
                                    components::icon_button(
                                        "login-result-close",
                                        gpui_kit::component::IconName::Close,
                                        "关闭登录提示",
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.login_result = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                    })
                    .when(self.account_menu, |root| {
                        // Keep the scrim behind the panel and above the whole
                        // content area through mouse-up. The title bar stays usable.
                        root.child(
                            div()
                                .id("account-dismiss")
                                .absolute()
                                .inset_0()
                                .occlude()
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.account_menu = false;
                                    cx.stop_propagation();
                                    cx.notify();
                                }))
                                .on_mouse_down_out(cx.listener(|app, _, _, cx| {
                                    app.account_menu = false;
                                    cx.notify();
                                })),
                        )
                        .child(self.render_account_menu(cx))
                    })
                    .when_some(self.login.as_ref(), |root, dialog| {
                        root.child(dialog.render(window, cx))
                    })
                    .children(pages::SettingsPage::installation_overlay(
                        &self.settings,
                        cx,
                    )),
            )
    }
}
