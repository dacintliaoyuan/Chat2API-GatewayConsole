//! 账号入口和登录窗口由壳层持有，跨页使用同一轮登录。
use super::services::{GatewayInstanceIdentity, GatewayReadTarget};
use super::{ConsoleApp, Page};
use crate::account::{self, AuthAdmin as _, AuthState, Credentials, HttpAuthAdmin};
use crate::account::{AccountForm, FormError, LoadOutcome};
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex, ActiveTheme as _, Disableable as _, IconName,
};
use gpui_kit::component::{
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, Context, IntoElement, TestSupportExt as _, Window};
use gpui_kit::{Entity, Subscription};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

#[cfg(windows)]
const REMEMBER_STORAGE_HINT: &str = "验证成功后，账号和密码由 Windows 当前用户 DPAPI 保护";
#[cfg(not(windows))]
const REMEMBER_STORAGE_HINT: &str = "验证成功后，账号和密码将保存在本机";

fn login_failure_text(status: &account::AuthStatus) -> String {
    for code in [&status.error, &status.manual_reason, &status.detail]
        .into_iter()
        .flatten()
    {
        if let Some((short, _)) = account::browser_launch_failure_reason(code) {
            return format!("{short}，请查看登录记录");
        }
    }
    status.label.clone()
}

pub(super) struct Dialog {
    opened: std::time::Instant,
    first: bool,
    recovering: bool,
    changing: bool,
    progress: Option<String>,
    step_hint: Option<&'static str>,
    limit: Option<account::AuthStatus>,
    saving: bool,
    cancel: Arc<AtomicBool>,
    account: Entity<InputState>,
    password: Entity<InputState>,
    masked: bool,
    owner: Option<String>,
    gateway_url: String,
    remember: bool,
    field: Option<FormError>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl ConsoleApp {
    pub(super) fn open_login(&mut self, first: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .login
            .as_ref()
            .is_some_and(|dialog| dialog.progress.is_some())
        {
            return;
        }
        self.login_generation = self.login_generation.wrapping_add(1);
        self.account_menu = false;
        self.login_result = None;
        let owner = self.account_name();
        let gateway_url = self.services.base_url();
        if let Some(mut dialog) = self
            .paused_login
            .take()
            .filter(|d| d.owner == owner && d.gateway_url == gateway_url && !d.changing)
        {
            dialog.opened = std::time::Instant::now();
            dialog.first = first;
            dialog
                .account
                .update(cx, |input, cx| input.focus(window, cx));
            self.show_login_dialog(dialog, cx);
            return;
        }
        let saved = owner.clone().unwrap_or_default();
        let account = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("UM 账号")
                .default_value(saved)
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("UM 密码")
                .masked(true)
        });
        let subscriptions = [&account, &password]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.submit_login(window, cx);
                    } else if matches!(event, InputEvent::Change) {
                        if let Some(dialog) = this.login.as_mut() {
                            dialog.field = None;
                            dialog.error = None;
                            cx.notify();
                        }
                    }
                })
            })
            .collect();
        account.update(cx, |input, cx| input.focus(window, cx));
        let saved_unusable = matches!(
            &*self
                .services
                .credentials
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            LoadOutcome::Unusable(_)
        );
        let dialog = Dialog {
            opened: std::time::Instant::now(),
            first,
            recovering: false,
            changing: false,
            progress: None,
            step_hint: None,
            limit: None,
            saving: false,
            cancel: Arc::new(AtomicBool::new(false)),
            account,
            password,
            masked: true,
            owner,
            gateway_url,
            remember: true,
            field: None,
            error: saved_unusable.then(|| "保存的登录信息不可用，请重新输入账号和密码".into()),
            _subscriptions: subscriptions,
        };
        self.show_login_dialog(dialog, cx);
    }

    fn show_login_dialog(&mut self, mut dialog: Dialog, cx: &mut Context<Self>) {
        if let Some(auth) = &self.auth_status {
            if auth.limit_message().is_none() {
                dialog.limit = None;
            } else if dialog.limit.as_ref() != Some(auth) {
                dialog.set_limit(auth.clone(), cx);
            }
        }
        self.login = Some(dialog);
        cx.notify();
    }

    pub(super) fn open_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login.is_some() {
            return;
        }
        let resume = self.auth_status.as_ref().is_some_and(|auth| {
            account::manual_takeover_status(auth) && !auth.needs_credential_update()
        }) && self.auth_instance.as_ref().is_some_and(|instance| {
            self.services.gateway_instance_identity().as_ref() == Some(instance)
        });
        self.open_login(false, window, cx);
        if let Some(dialog) = self.login.as_mut() {
            dialog.recovering = true;
        }
        if resume {
            self.conceal_password(window, cx);
            self.run_login(None, cx);
        }
    }

    fn account_name(&self) -> Option<String> {
        if let Some(name) = self.services.session_name() {
            return Some(name);
        }
        match &*self.services.credentials.lock().unwrap() {
            LoadOutcome::Loaded(pair) => Some(pair.account.clone()),
            _ => None,
        }
    }

    pub(super) fn conceal_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.login.as_mut().filter(|d| !d.masked) {
            dialog.masked = true;
            dialog
                .password
                .update(cx, |input, cx| input.set_masked(true, window, cx));
            cx.notify();
        }
    }

    fn submit_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conceal_password(window, cx);
        let saved = self.account_name();
        let Some(dialog) = self.login.as_mut() else {
            return;
        };
        if !dialog.changing && dialog.blocked() {
            return;
        }
        let mut form = AccountForm::new(None);
        form.set_account(&dialog.account.read(cx).value());
        form.set_password(&dialog.password.read(cx).value());
        if dialog.progress.is_some() {
            return;
        }
        let pair = match form.validate() {
            Ok(pair) => pair,
            Err(e) => {
                dialog.field = Some(e);
                cx.notify();
                return;
            }
        };
        if dialog.changing {
            if saved.is_some_and(|name| name.eq_ignore_ascii_case(&pair.account)) {
                dialog.error = Some("请输入另一个 UM 账号".into());
                cx.notify();
                return;
            }
            self.verify_change(pair, cx);
            return;
        }
        if saved.is_some_and(|name| !name.eq_ignore_ascii_case(&pair.account)) {
            dialog.error = Some("账号与本实例不一致，请使用更换账号".into());
            cx.notify();
            return;
        }
        self.run_login(Some(pair), cx);
    }

    fn verify_change(&mut self, pair: Credentials, cx: &mut Context<Self>) {
        let Some(handle) = self.window_handle else {
            return;
        };
        let Some(dialog) = self.login.as_mut() else {
            return;
        };
        dialog.progress = Some("正在隔离核验新账号，当前账号继续服务".into());
        dialog.cancel = Arc::new(AtomicBool::new(false));
        let cancel = dialog.cancel.clone();
        let remember = dialog.remember;
        let paths = self.services.paths.clone();
        // The login worker reports stage changes on a background thread.
        // Forward them at the same cadence as the existing login status UI.
        let progress = Arc::new(std::sync::Mutex::new(String::new()));
        let reporter = progress.clone();
        let flag = cancel.clone();
        cx.spawn(async move |this, cx| {
            let task = cx.background_spawn(async move {
                crate::gateway::change::Candidate::verify(&paths, pair, remember, &flag, |msg| {
                    *reporter.lock().unwrap_or_else(|e| e.into_inner()) = msg.to_owned();
                })
            });
            let tracker = this.clone();
            let watching = cancel.clone();
            let _progress = cx.spawn(async move |cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if watching.load(Ordering::Acquire) {
                    break;
                }
                let message =
                    std::mem::take(&mut *progress.lock().unwrap_or_else(|e| e.into_inner()));
                if !message.is_empty() {
                    let _ = tracker.update(cx, |app, cx| {
                        if let Some(d) = app.login.as_mut() {
                            if Arc::ptr_eq(&d.cancel, &watching) {
                                d.progress = Some(message);
                                cx.notify();
                            }
                        }
                    });
                }
            });
            let result = task.await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    let Some(d) = app.login.as_mut() else {
                        return;
                    };
                    if !Arc::ptr_eq(&d.cancel, &cancel) {
                        return;
                    }
                    let result = if cancel.load(Ordering::Acquire) {
                        Err("已取消更换账号".into())
                    } else {
                        result
                    };
                    match result {
                        Err(error) => {
                            d.progress = None;
                            d.error = Some(error);
                        }
                        Ok(next) => {
                            app.login = None;
                            if let Err(e) = app
                                ._overview
                                .update(cx, |page, cx| page.change_verified(next, window, cx))
                            {
                                app.login_result = Some(e);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn run_login(&mut self, pair: Option<Credentials>, cx: &mut Context<Self>) {
        let Some(dialog) = self.login.as_mut() else {
            return;
        };
        if dialog.progress.is_some() || dialog.blocked() {
            return;
        }
        dialog.limit = None;
        let target = match self.services.gateway_read_target() {
            Ok(target) => target,
            Err(error) => {
                dialog.error = Some(format!("本机网关尚未就绪：{}", error.reason("登录")));
                cx.notify();
                return;
            }
        };
        let token = target.token().clone();
        let base = target.base_url().to_string();
        let services = Arc::clone(&self.services);
        let remember = dialog.remember;
        dialog.cancel = Arc::new(AtomicBool::new(false));
        let cancel = dialog.cancel.clone();
        dialog.progress = Some("正在联系本机网关".into());
        dialog.step_hint = Some(if pair.is_some() {
            "正在申请账号登录。"
        } else {
            "正在申请打开 Edge 登录窗口。"
        });
        dialog.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let admin = Arc::new(HttpAuthAdmin::new());
            let token = Arc::new(token);
            let mut round = None;
            let mut first = true;
            loop {
                let (a, b, t, input, stop, read_services, read_target) = (
                    admin.clone(),
                    base.clone(),
                    token.clone(),
                    if first { pair.clone() } else { None },
                    cancel.clone(),
                    Arc::clone(&services),
                    target.clone(),
                );
                let result = cx
                    .background_spawn(async move {
                        if !read_services.gateway_read_target_is_current(&read_target) {
                            return Err("本机网关实例已变化，请重新确认登录状态".to_string());
                        }
                        if stop.load(Ordering::Acquire) {
                            if let Some(expected) = round {
                                a.cancel_round(&b, &t, expected)?;
                            }
                            return Err("登录已取消".to_string());
                        }
                        let result = if first {
                            a.submit(&b, &t, input.as_ref())
                        } else {
                            a.read_status(&b, &t)
                        };
                        if !read_services.gateway_read_target_is_current(&read_target) {
                            return Err("本机网关实例已变化，请重新确认登录状态".to_string());
                        }
                        result
                    })
                    .await;
                if first {
                    round = result.as_ref().ok().and_then(|status| status.round);
                    first = false;
                }
                let again = this
                    .update(cx, |app, cx| {
                        let Some(d) = app
                            .login
                            .as_mut()
                            .filter(|d| Arc::ptr_eq(&cancel, &d.cancel))
                        else {
                            return false;
                        };
                        cx.notify();
                        let status = match result {
                            Err(error) => {
                                d.progress = None;
                                d.error = Some(error);
                                return false;
                            }
                            Ok(status)
                                if !app.services.gateway_read_target_is_current(&target)
                                    || status.round != round =>
                            {
                                d.progress = None;
                                d.error = Some("网关或登录轮次已变化，未保存本次输入".into());
                                return false;
                            }
                            Ok(_) if cancel.load(Ordering::Acquire) => return true,
                            Ok(status) => status,
                        };
                        d.step_hint = None;
                        match status.state {
                            AuthState::LoggingIn => {
                                let (title, help) = status.login_step(pair.is_none());
                                d.progress = Some(title.into());
                                d.step_hint = Some(help);
                                true
                            }
                            AuthState::Valid => {
                                if let Some(pair) = pair.as_ref() {
                                    if round.is_none() {
                                        d.progress = None;
                                        d.error = Some("网关未返回登录轮次，未保存本次输入".into());
                                        return false;
                                    }
                                    d.saving = true;
                                    d.progress = Some("正在同步本机登录偏好…".into());
                                    app.sync_login(
                                        status,
                                        pair.account.clone(),
                                        remember.then(|| pair.clone()),
                                        token.clone(),
                                        cancel.clone(),
                                        target.clone(),
                                        cx,
                                    );
                                } else {
                                    app.services.set_session_name(None);
                                    app.login_completed(
                                        status,
                                        "已通过浏览器登录".into(),
                                        target.identity(),
                                        cx,
                                    );
                                }
                                false
                            }
                            _ => {
                                d.progress = None;
                                if status.limit_message().is_some() {
                                    app.auth_status = Some(status.clone());
                                    d.set_limit(status, cx);
                                } else {
                                    d.error = Some(
                                        status
                                            .manual_reason_label()
                                            .unwrap_or_else(|| login_failure_text(&status)),
                                    );
                                }
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
            }
        })
        .detach();
    }

    /// 登录核验后再写本机偏好。这段时间不能把已经提交的写入显示为可取消。
    fn sync_login(
        &mut self,
        status: account::AuthStatus,
        account: String,
        credentials: Option<Credentials>,
        token: Arc<crate::gateway::ControlToken>,
        cancel: Arc<AtomicBool>,
        target: GatewayReadTarget,
        cx: &mut Context<Self>,
    ) {
        let services = self.services.clone();
        let base = target.base_url().to_string();
        let round = status.round.expect("提交表单前已经核对轮次");
        cx.spawn(async move |this, cx| {
            let identity = target.identity().clone();
            let read_target = target.clone();
            let result = cx
                .background_spawn(async move {
                    use account::LoginCredentialSyncError as Error;
                    let path = account::credentials_path(&services.paths.app_data);
                    let mut supervisor = services
                        .supervisor
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if !services.gateway_read_target_is_current(&read_target) {
                        return Err("网关已切换，未保存本次输入".to_string());
                    }
                    let outcome = account::sync_verified_login_credentials(
                        &HttpAuthAdmin::new(),
                        &base,
                        &token,
                        round,
                        &path,
                        credentials.as_ref(),
                    );
                    if !services.gateway_read_target_is_current(&read_target) {
                        return Err("本机网关实例已变化，未保存本次输入".to_string());
                    }
                    let (next, state, message) = match outcome {
                        Ok(_) => {
                            let state = credentials
                                .clone()
                                .map(LoadOutcome::Loaded)
                                .unwrap_or(LoadOutcome::Missing);
                            let message = if credentials.is_some() {
                                "已登录，账号密码已保存"
                            } else {
                                "已登录，未保存密码"
                            };
                            (credentials, state, message.to_string())
                        }
                        Err(
                            error @ (Error::StaleRound(_)
                            | Error::RoundNotVerified(_)
                            | Error::RoundChanged { .. }),
                        ) => {
                            return Err(error.to_string());
                        }
                        Err(error) => {
                            let reason = format!("已登录，本机凭据更新失败：{error}");
                            (None, LoadOutcome::Unusable(reason.clone()), reason)
                        }
                    };
                    if let Some(sup) = supervisor.as_mut() {
                        sup.set_credentials(next);
                    }
                    services.set_credentials(state);
                    services.set_session_name(Some(account));
                    Ok(message)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let Some(dialog) = app
                    .login
                    .as_mut()
                    .filter(|d| Arc::ptr_eq(&d.cancel, &cancel))
                else {
                    return;
                };
                dialog.saving = false;
                dialog.progress = None;
                if !app.services.gateway_read_target_same_instance(&target) {
                    dialog.error = Some("网关实例已切换，请重新确认登录状态".into());
                } else {
                    match result {
                        Ok(message) => app.login_completed(status, message, &identity, cx),
                        Err(reason) => dialog.error = Some(reason),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn login_completed(
        &mut self,
        status: account::AuthStatus,
        message: String,
        instance: &GatewayInstanceIdentity,
        cx: &mut Context<Self>,
    ) {
        let current_instance = self
            .services
            .gateway_instance_identity()
            .filter(|current| current.same_instance(instance));
        let Some(current_instance) = current_instance else {
            if let Some(dialog) = self.login.as_mut() {
                dialog.progress = None;
                dialog.error = Some("本机网关实例已变化，请重新确认登录状态".into());
            }
            cx.notify();
            return;
        };
        self.login_generation = self.login_generation.wrapping_add(1);
        self.dismissed_login_round = None;
        self.login_result = Some(message);
        self.auth_status = Some(status.clone());
        self.auth_instance = Some(current_instance.clone());
        self.account_state = Some(AuthState::Valid);
        self.settings.update(cx, |page, cx| {
            page.accept_status(&status, &current_instance, cx)
        });
        let recovering = self.login.as_ref().is_some_and(|dialog| dialog.recovering);
        self.dismiss_login(cx);
        // Navigation advances the read epoch. In-place recovery must
        // invalidate pre-login snapshots too, before the new read starts.
        if recovering {
            self.services.bump_refresh();
        } else {
            self.set_page_inner(Page::Overview, cx);
        }
        self._overview.update(cx, |page, cx| page.refresh_now(cx));
    }

    pub(super) fn login_banner(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let auth = self.auth_status.as_ref()?;
        if self.login.is_some() {
            return None;
        }
        let limited = auth.limit_message();
        let manual = account::manual_takeover_status(auth);
        let update = auth.needs_credential_update();
        let (message, action) = match auth.state {
            AuthState::Valid => return None,
            AuthState::NeedsLogin if limited.is_some() => (limited.unwrap_or_default(), None),
            _ if auth.manual_reason.as_deref() == Some("duo_prompt_waiting") => (
                "请在手机上确认 Duo 推送，确认后将自动继续".to_string(),
                None,
            ),
            _ if manual || update => (
                auth.manual_reason_label()
                    .unwrap_or_else(|| "需要本人完成登录".into()),
                Some(if update {
                    "更新账号密码"
                } else {
                    "继续登录"
                }),
            ),
            AuthState::LoggingIn if super::notify::duo_waiting(auth) => {
                ("正在完成 Duo 验证".into(), None)
            }
            AuthState::LoggingIn if auth.phase.is_some() => (auth.login_step(false).0.into(), None),
            AuthState::LoggingIn => ("正在自动恢复 UM 登录…".into(), None),
            AuthState::Unknown => ("暂时无法核验 UM 登录状态".into(), None),
            AuthState::Cancelled => ("已取消登录".into(), Some("重新登录")),
            AuthState::Failed => (login_failure_text(auth), Some("继续登录")),
            AuthState::NeedsLogin if self.account_name().is_some() => {
                ("UM 需要重新登录".into(), Some("继续登录"))
            }
            AuthState::NeedsLogin => return None,
        };
        if auth.state == AuthState::Failed
            && auth.round.is_some()
            && self.dismissed_login_round == auth.round
        {
            return None;
        }
        Some(
            h_flex()
                .id("login-banner")
                .test_support()
                .aria_label(message.clone())
                .px_3()
                .py_1()
                .text_sm()
                .gap_2()
                .items_center()
                .bg(cx.theme().warning.opacity(0.10))
                .flex_wrap()
                .child(div().flex_1().min_w(px(132.)).child(message))
                .when_some(auth.round, |s, round| {
                    s.child(
                        Button::new("account-round")
                            .compact()
                            .label("查看登录记录")
                            .on_click(cx.listener(move |app, _, w, cx| {
                                app.open_evidence(
                                    super::evidence::Target::Login { round, key: None },
                                    w,
                                    cx,
                                )
                            })),
                    )
                })
                .when_some(action, |s, label| {
                    s.child(
                        Button::new("login-banner-continue")
                            .compact()
                            .label(label)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.open_recovery(window, cx);
                            })),
                    )
                })
                .when(
                    auth.state == AuthState::Failed && auth.round.is_some(),
                    |bar| {
                        let round = auth.round;
                        bar.child(
                            Button::new("dismiss-login-round")
                                .compact()
                                .ghost()
                                .label("收起")
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.dismissed_login_round = round;
                                    cx.notify();
                                })),
                        )
                    },
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_account_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.account_name().unwrap_or_else(|| "UM 账号".into());
        v_flex()
            .id("account-menu")
            .test_support()
            .track_focus(&self.account_focus)
            .on_key_down(
                cx.listener(|app, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        app.account_menu = false;
                        app.account_focus.focus(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .absolute()
            .left(px(8.))
            .bottom(px(84.))
            .w(px(210.))
            .p_2()
            .gap_1()
            .rounded_md()
            .occlude()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("account-menu-name")
                    .test_support()
                    .aria_label(name.clone())
                    .w_full()
                    .truncate()
                    .text_sm()
                    .child(name.clone())
                    .tooltip(move |w, cx| Tooltip::new(name.clone()).build(w, cx)),
            )
            .child(
                Button::new("account-relogin")
                    .label("重新登录")
                    .on_click(cx.listener(|app, _, w, cx| {
                        app.paused_login = None;
                        app.open_login(false, w, cx);
                        app.run_login(None, cx);
                    })),
            )
            .child(
                Button::new("account-change")
                    .label("更换账号")
                    .on_click(cx.listener(|app, _, w, cx| {
                        app.paused_login = None;
                        app.open_login(false, w, cx);
                        if let Some(d) = app.login.as_mut() {
                            d.changing = true;
                            d.account.update(cx, |input, cx| input.set_value("", w, cx));
                        }
                    })),
            )
            .child(
                Button::new("account-signout")
                    .label("退出登录")
                    .on_click(cx.listener(|app, _, window, cx| {
                        app.account_menu = false;
                        app.paused_login = None;
                        app._overview.update(cx, |page, cx| {
                            page.protect(super::pages::overview::Operation::SignOut, window, cx)
                        });
                        cx.notify();
                    })),
            )
            .child(
                Button::new("account-update")
                    .label("更新账号密码")
                    .on_click(cx.listener(|app, _, w, cx| app.open_login(false, w, cx))),
            )
    }

    // Closing just the form can be followed by resuming this login. Explicit
    // cancellation, a different account or a completed flow discards it.
    fn pause_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conceal_password(window, cx);
        let first = self.login.as_ref().is_some_and(|d| d.first);
        self.paused_login = self.login.take().filter(|d| !d.changing);
        self.finish_intro(first, cx);
    }

    fn dismiss_login(&mut self, cx: &mut Context<Self>) {
        self.paused_login = None;
        let first = self.login.take().is_some_and(|d| d.first);
        self.finish_intro(first, cx);
    }

    fn finish_intro(&mut self, first: bool, cx: &mut Context<Self>) {
        if first {
            // An explicit skip must leave the entry usable even before the
            // first health response. Do not infer that this user is signed out.
            self.account_state.get_or_insert(AuthState::Unknown);
            let mut config = self.services.config_snapshot();
            config.intro_dismissed = true;
            if let Err(reason) = self.services.save_config(&config) {
                self.login_result = Some(format!(
                    "{} · 首次登录偏好保存失败：{reason}",
                    self.login_result.as_deref().unwrap_or("已跳过")
                ));
            }
        }
        cx.notify();
    }

    pub(super) fn account_entry(
        &self,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (name, status) = match self.account_state {
            None => ("UM 账号".to_string(), Some("确认中")),
            Some(AuthState::Unknown) => ("UM 账号".to_string(), Some("状态未知")),
            Some(AuthState::Valid) => (
                self.account_name().unwrap_or_else(|| "UM 账号".into()),
                Some("已登录"),
            ),
            Some(AuthState::LoggingIn) => ("UM 账号".to_string(), Some("登录中")),
            _ => ("登录 UM 账号".to_string(), None),
        };
        let label = status.map_or_else(|| name.clone(), |text| format!("{name}，{text}"));
        // 登录状态异步返回时，保持上方设置和帮助的点击位置不变。
        let height = if !collapsed {
            px(44.).max(cx.theme().font_size * 2.65)
        } else {
            px(44.)
        };
        let row = h_flex()
            .id("sidebar-account")
            .test_support()
            .when(!self.account_menu, |row| {
                row.track_focus(&self.account_focus)
            })
            .aria_label(label.clone())
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .h(height)
            .flex_shrink_0()
            .rounded_md()
            .when(self.account_state.is_some(), |row| {
                row.cursor_pointer()
                    .hover(|s| s.bg(cx.theme().secondary_hover))
            })
            .when(collapsed, |s| s.justify_center())
            .tooltip(move |w, c| Tooltip::new(label.clone()).build(w, c))
            .on_click(cx.listener(|this, _, w, cx| match this.account_state {
                None => {}
                Some(AuthState::Valid) => {
                    this.account_menu = !this.account_menu;
                    this.account_focus.focus(w, cx);
                    cx.notify();
                }
                Some(_) => this.open_login(false, w, cx),
            }));
        let muted = cx.theme().muted_foreground;
        super::components::inline_action("sidebar-account", IconName::User, move |glyph| {
            row.child(glyph.size(px(18.)).flex_shrink_0())
                .when(!collapsed, |s| {
                    s.child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("sidebar-account-name")
                                    .test_support()
                                    .aria_label(name.clone())
                                    .w_full()
                                    .truncate()
                                    .text_sm()
                                    .child(name),
                            )
                            .when_some(status, |column, text| {
                                column.child(
                                    div()
                                        .id("sidebar-account-status")
                                        .test_support()
                                        .aria_label(text)
                                        .text_xs()
                                        .text_color(muted)
                                        .child(text),
                                )
                            }),
                    )
                })
        })
    }
}

impl Dialog {
    fn blocked(&self) -> bool {
        self.limit
            .as_ref()
            .and_then(|limit| limit.retry_at)
            .is_some_and(|at| at > chrono::Local::now())
    }

    fn set_limit(&mut self, status: account::AuthStatus, cx: &mut Context<ConsoleApp>) {
        self.error = None;
        self.limit = Some(status);
        let Some(deadline) = self.limit.as_ref().and_then(|s| s.retry_at) else {
            return;
        };
        let Ok(wait) = (deadline - chrono::Local::now()).to_std() else {
            return;
        };
        // 后台不会在额度释放的瞬间通知对话框。到时只重绘，不主动提交账号。
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub(super) fn is_idle_intro(&self) -> bool {
        self.first && self.progress.is_none() && !self.saving && !self.changing && !self.recovering
    }

    pub(super) fn render(
        &self,
        window: &mut Window,
        cx: &mut Context<ConsoleApp>,
    ) -> impl IntoElement {
        let t = super::theme::progress(Some(self.opened), 160, window, cx);
        let limit = self
            .limit
            .as_ref()
            .and_then(account::AuthStatus::limit_message);
        let blocked = !self.changing && self.blocked();
        let masked = self.masked;
        let storage = if self.remember {
            REMEMBER_STORAGE_HINT
        } else {
            "不保存密码，仍可复用有效登录态"
        };
        let hint = |id: &'static str, text: String| {
            div()
                .id(id)
                .test_support()
                .aria_label(text.clone())
                .text_xs()
                .text_color(cx.theme().danger)
                .child(text)
        };
        div()
            .id("login-layer")
            .test_support()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::black().opacity(0.24))
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .child(
                v_flex()
                    .id("login-dialog")
                    .test_support()
                    .on_key_down(cx.listener(|app, event: &gpui_kit::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "escape"
                            && app.login.as_ref().is_some_and(|d| d.progress.is_none())
                        {
                            app.dismiss_login(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .aria_label(if self.changing {
                        "更换 UM 账号"
                    } else {
                        "登录 UM 账号"
                    })
                    .w(px(382. + 8. * t))
                    .opacity(t)
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .bg(cx.theme().background)
                    .rounded_lg()
                    .border_1()
                    .border_color(cx.theme().border)
                    .p_4()
                    .gap_2()
                    .text_sm()
                    .when_some(self.progress.clone(), |s, msg| {
                        s.child(
                            div()
                                .id("login-progress")
                                .test_support()
                                .aria_label(msg.clone())
                                .font_semibold()
                                .child(msg),
                        )
                        .when_some(self.step_hint, |s, hint| {
                            s.child(
                                div()
                                    .id("login-step-hint")
                                    .test_support()
                                    .aria_label(hint)
                                    .text_color(cx.theme().muted_foreground)
                                    .child(hint),
                            )
                        })
                        .when(!self.saving, |bar| {
                            bar.child(Button::new("login-cancel").label("取消").on_click(
                                cx.listener(|app, _, window, cx| {
                                    if let Some(d) = app.login.as_mut() {
                                        d.cancel.store(true, Ordering::Release);
                                        d.account.update(cx, |field, cx| {
                                            field.set_value("", window, cx)
                                        });
                                        d.password.update(cx, |field, cx| {
                                            field.set_value("", window, cx)
                                        });
                                        d.step_hint = None;
                                        d.progress = Some("正在取消…".into());
                                        cx.notify();
                                    }
                                }),
                            ))
                        })
                    })
                    .when(self.progress.is_none(), |s| {
                        s.child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .child(div().font_semibold().child(if self.changing {
                                    "更换 UM 账号"
                                } else {
                                    "登录 UM 账号"
                                }))
                                .child(
                                    super::components::icon_button(
                                        "login-close",
                                        IconName::Close,
                                        "关闭登录窗口",
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| this.pause_login(window, cx),
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("UM 账号"),
                        )
                        .child(
                            Input::new(&self.account)
                                .id("login-account")
                                .aria_label("UM 账号")
                                .tab_index(1),
                        )
                        .when(self.field == Some(FormError::AccountRequired), |s| {
                            s.child(hint(
                                "login-account-error",
                                FormError::AccountRequired.message().into(),
                            ))
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("密码"),
                        )
                        .child(
                            Input::new(&self.password)
                                .id("login-password")
                                .tab_index(2)
                                .aria_label(if masked {
                                    "UM 密码，已隐藏"
                                } else {
                                    "UM 密码，已显示"
                                })
                                .suffix(
                                    super::components::icon_button(
                                        "login-toggle",
                                        if masked {
                                            IconName::Eye
                                        } else {
                                            IconName::EyeOff
                                        },
                                        if masked {
                                            "显示密码"
                                        } else {
                                            "隐藏密码"
                                        },
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            if let Some(dialog) = this.login.as_mut() {
                                                dialog.masked = !dialog.masked;
                                                dialog.password.update(cx, |input, cx| {
                                                    input.set_masked(dialog.masked, window, cx);
                                                });
                                                cx.notify();
                                            }
                                        },
                                    )),
                                ),
                        )
                        .when(self.field == Some(FormError::PasswordRequired), |s| {
                            s.child(hint(
                                "login-password-error",
                                FormError::PasswordRequired.message().into(),
                            ))
                        })
                        .child(
                            Checkbox::new("login-remember")
                                .checked(self.remember)
                                .label("记住账号和密码")
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    if let Some(d) = this.login.as_mut() {
                                        d.remember = *checked;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            div()
                                .id("login-storage")
                                .test_support()
                                .aria_label(storage)
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(storage),
                        )
                        .when_some(
                            if self.changing {
                                self.error.clone()
                            } else {
                                limit.or_else(|| self.error.clone())
                            },
                            |s, e| s.child(hint("login-error", e)),
                        )
                        .child(
                            Button::new("login-submit")
                                .disabled(blocked)
                                .primary()
                                .label(if self.changing {
                                    "验证并更换"
                                } else {
                                    "登录"
                                })
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.submit_login(window, cx)
                                    }),
                                ),
                        )
                        .when(!self.changing, |form| {
                            form.child(div().w_full().h(px(1.)).bg(cx.theme().border))
                                .child(
                                    Button::new("login-browser")
                                        .disabled(blocked)
                                        .ghost()
                                        .label("使用浏览器登录")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.conceal_password(window, cx);
                                            this.run_login(None, cx)
                                        })),
                                )
                        })
                        .when(self.first, |s| {
                            s.child(
                                Button::new("login-skip")
                                    .ghost()
                                    .label("暂时跳过")
                                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_login(cx))),
                            )
                        })
                    }),
            )
    }
}
