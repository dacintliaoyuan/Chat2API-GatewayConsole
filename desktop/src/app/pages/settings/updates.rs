//! 面板只在后台访问网络、偏好和暂存文件。一次只处理一个明确的用户选择。
use super::*;
use crate::config::update::{
    CheckTrigger, UpdateChannel, UpdatePreferences, AUTO_CHECK_INTERVAL_SECONDS,
};
use crate::updates::{
    apply::InstallProgress,
    flow::{CheckOutcome, CheckSkip, VerifiedUpdateCandidate, VerifiedUpdateDownload},
    runtime::{Change, Client},
    source::CancellationToken,
    AttachmentKind,
};
use std::sync::atomic::AtomicBool;

mod presentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Check(CheckTrigger),
    Automatic(bool),
    Channel(UpdateChannel),
    Download,
    Defer,
    Discard,
    Install,
}

#[derive(Clone)]
struct Running {
    action: Action,
    cancel: CancellationToken,
    stopping: Arc<AtomicBool>,
    phase: Arc<Mutex<InstallProgress>>,
}

impl Running {
    fn new(action: Action) -> Self {
        Self {
            action,
            cancel: CancellationToken::new(),
            stopping: Default::default(),
            phase: Arc::new(Mutex::new(InstallProgress::Verifying)),
        }
    }
    fn cancel(&self) {
        self.stopping.store(true, Ordering::Release);
        self.cancel.cancel();
    }
    fn progress(&self) -> InstallProgress {
        self.phase.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn can_cancel(&self) -> bool {
        match self.action {
            Action::Download | Action::Check(_) => true,
            Action::Install => !matches!(self.progress(), InstallProgress::HandingOff),
            _ => false,
        }
    }
}

#[derive(Default)]
struct Backend {
    candidate: Option<VerifiedUpdateCandidate>,
    download: Option<VerifiedUpdateDownload>,
}

#[derive(Clone)]
struct Offer {
    version: String,
    notes: String,
    kind: AttachmentKind,
    bytes: u64,
    ready: bool,
}

#[derive(Default)]
struct View {
    prefs: Option<UpdatePreferences>,
    preference_error: Option<&'static str>,
    offer: Option<Offer>,
    status: Option<(String, Tone)>,
    packaged: bool,
}

#[derive(Default)]
pub(super) struct Panel {
    backend: Backend,
    view: View,
    busy: Option<Running>,
    confirm: bool,
    banner: bool,
    scheduled: Option<gpui_kit::Task<()>>,
}

impl Panel {
    pub(super) fn dismiss_banner(&mut self) {
        self.banner = false;
    }
    fn show_banner(&self, on_settings: bool, about: bool) -> bool {
        self.banner && !(on_settings && about)
    }
}

fn automatic_delay(last: Option<i64>, now: i64, interrupted: bool) -> i64 {
    let interval = AUTO_CHECK_INTERVAL_SECONDS;
    let seconds = last
        .map(|t| t.saturating_add(interval).saturating_sub(now))
        .unwrap_or(0);
    // 未能写入检查时间时也不应因错误或取消而立即重复请求。
    if seconds <= 0 && interrupted {
        interval
    } else {
        seconds.clamp(0, interval)
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(job) = self.busy.as_ref() {
            job.cancel();
        }
    }
}

impl Backend {
    fn clear_download(&mut self) -> Result<(), String> {
        if let Some(package) = self.download.take() {
            package
                .cleanup()
                .map_err(|_| "更新暂存文件未能清理，请检查应用数据目录")?;
        }
        Ok(())
    }

    fn run(
        &mut self,
        client: &Client,
        job: &Running,
        services: &Services,
    ) -> Result<(String, Tone), String> {
        let now = chrono::Utc::now().timestamp();
        let good = |message: &str| Ok((message.to_owned(), Tone::Good));
        match job.action {
            Action::Check(trigger) => {
                if self.download.is_some() {
                    return Err("请先安装或移除已下载的更新".into());
                }
                let result = client.check(trigger, &job.cancel)?;
                if job.cancel.is_cancelled() {
                    return Ok(("已取消检查".into(), Tone::Neutral));
                }
                self.candidate = None;
                match result {
                    CheckOutcome::UpdateAvailable(candidate) => {
                        self.candidate = Some(candidate);
                        good("发现新版本")
                    }
                    CheckOutcome::NoUpdate { .. } => good("当前频道没有更新版本"),
                    CheckOutcome::Skipped(CheckSkip::Disabled) => {
                        Ok(("已关闭自动检查".into(), Tone::Neutral))
                    }
                    CheckOutcome::Skipped(CheckSkip::TooSoon { .. }) => {
                        Ok((String::new(), Tone::Neutral))
                    }
                    CheckOutcome::Deferred { .. } => Ok(("已推迟提醒".into(), Tone::Neutral)),
                    CheckOutcome::Skipped(_) => Err("暂时无法读取更新偏好".into()),
                }
            }
            Action::Automatic(on) => {
                client.change(Change::Automatic(on), now)?;
                good(if on {
                    "已开启自动检查"
                } else {
                    "已关闭自动检查"
                })
            }
            Action::Channel(channel) => {
                if self.download.is_some() {
                    return Err("请先安装或移除已下载的更新".into());
                }
                client.change(Change::Channel(channel), now)?;
                self.candidate = None;
                good("频道已切换，可以重新检查更新")
            }
            Action::Download => {
                let c = self.candidate.as_ref().ok_or("请先检查更新")?;
                if self.download.is_some() {
                    return Err("已下载此版本".into());
                }
                let package = client.download(c, &job.cancel)?;
                self.download = Some(package);
                if job.cancel.is_cancelled() {
                    self.clear_download()?;
                    return Ok(("已取消下载".into(), Tone::Neutral));
                }
                good("已验证签名和文件摘要，可以安装")
            }
            Action::Defer => {
                let c = self.candidate.as_ref().ok_or("请先检查更新")?;
                client.confirm_channel(c)?;
                client.change(Change::Defer(c.version()), now)?;
                self.candidate = None;
                let downloaded = self.download.is_some();
                self.clear_download()?;
                good(if downloaded {
                    "已移除下载包，24 小时内不再提醒此版本"
                } else {
                    "24 小时内不再自动提醒此版本，仍可手动检查"
                })
            }
            Action::Discard => {
                self.clear_download()?;
                Ok(("已移除下载包".into(), Tone::Neutral))
            }
            Action::Install => {
                self.install(client, job, services)?;
                good("正在退出并安装更新")
            }
        }
    }

    fn execute(&mut self, job: &Running, services: &Services) -> (View, bool) {
        let mut view = View::default();
        let client = services
            .config_path
            .as_deref()
            .ok_or("预览环境不检查更新")
            .and_then(Client::detect);
        let client = match client {
            Ok(client) => client,
            Err(reason) => {
                view.status = Some((reason.to_string(), Tone::Neutral));
                return (view, false);
            }
        };
        view.packaged = true;
        let result = self.run(&client, job, services);
        let exit = job.action == Action::Install && result.is_ok();
        view.status = Some(match result {
            Ok(status) => status,
            Err(message) if matches!(message.as_str(), "已取消" | "已取消更新安装") => {
                (message, Tone::Neutral)
            }
            Err(message) => (message, Tone::Bad),
        });
        match client.preferences() {
            Ok(p) => view.prefs = Some(p),
            Err(error) => view.preference_error = Some(error),
        }
        if let Some(candidate) = &self.candidate {
            view.offer = Some(Offer {
                version: candidate.version().to_string(),
                notes: candidate.notes().to_owned(),
                kind: client.kind(),
                bytes: candidate.attachment(client.kind()).size,
                ready: self.download.is_some(),
            });
        }
        (view, exit)
    }
}

impl SettingsPage {
    pub(super) fn start_updates(&mut self, cx: &mut Context<Self>) {
        self.run_update(Action::Check(CheckTrigger::Automatic), cx);
    }

    pub(crate) fn installation_pending(&self) -> bool {
        self.updates
            .busy
            .as_ref()
            .is_some_and(|job| job.action == Action::Install)
    }

    fn run_update(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.updates.busy.is_some() {
            return;
        }
        let p = &mut self.updates;
        if action == Action::Install && (!p.confirm || self.switching_port) {
            return;
        }
        if p.view.offer.as_ref().is_some_and(|o| o.ready)
            && matches!(action, Action::Channel(_) | Action::Check(_))
        {
            return;
        }
        let job = Running::new(action);
        p.confirm = false;
        p.banner = false;
        p.scheduled = None;
        p.busy = Some(job.clone());
        let mut backend = std::mem::take(&mut p.backend);
        let services = self.services.clone();
        cx.notify();
        if matches!(action, Action::Download | Action::Install) {
            self.watch_update(job.clone(), cx);
        }
        cx.spawn(async move |this, cx| {
            let (mut backend, view, exit) = cx
                .background_spawn(async move {
                    let (view, exit) = backend.execute(&job, &services);
                    (backend, view, exit)
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                let p = &mut page.updates;
                let late_cancel = p.busy.take().is_some_and(|job| job.cancel.is_cancelled());
                p.backend = std::mem::take(&mut backend);
                p.view = view;
                if exit {
                    // 助手已经确认接管。网关由同一事务排空，不再发第二次退出请求。
                    cx.quit();
                    return;
                }
                if late_cancel && action == Action::Download && p.backend.download.is_some() {
                    page.run_update(Action::Discard, cx);
                    return;
                }
                if late_cancel
                    && matches!(action, Action::Check(_))
                    && !matches!(p.view.status, Some((_, Tone::Bad)))
                {
                    p.view.offer = None;
                    p.backend.candidate = None;
                    p.view.status = Some(("已取消检查".to_string(), Tone::Neutral));
                }
                p.banner = action == Action::Check(CheckTrigger::Automatic)
                    && p.view.prefs.is_some()
                    && p.view.offer.is_some();
                page.schedule_update(late_cancel, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_update(&mut self, cancelled: bool, cx: &mut Context<Self>) {
        let Some(prefs) = self.updates.view.prefs.as_ref() else {
            return;
        };
        if !prefs.auto_check_enabled() || self.updates.view.offer.is_some() {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let interrupted = cancelled || matches!(self.updates.view.status, Some((_, Tone::Bad)));
        let wait = automatic_delay(prefs.last_auto_check_at(), now, interrupted);
        self.updates.scheduled = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(wait as u64))
                .await;
            let _ = this.update(cx, |page, cx| page.start_updates(cx));
        }));
    }

    fn watch_update(&self, job: Running, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let mut last = None;
            loop {
                // 界面最多每 100 毫秒合并一次网络字节计数，状态转换完成立即通知。
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let Some(page) = weak.upgrade() else { break };
                let current = (job.cancel.asset_bytes_received(), job.progress());
                let running = page.update(cx, |page, cx| {
                    if !page
                        .updates
                        .busy
                        .as_ref()
                        .is_some_and(|v| Arc::ptr_eq(&v.stopping, &job.stopping))
                    {
                        return false;
                    }
                    if last.as_ref() != Some(&current) {
                        last = Some(current);
                        cx.notify();
                    }
                    true
                });
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn show_updates(&mut self, cx: &mut Context<Self>) {
        self.navigation.active = Some(navigation::Category::About);
        self.navigation.reset_content_scroll();
        self.updates.banner = false;
        self.cancel_purge();
        cx.notify();
    }
}

impl Backend {
    #[cfg(windows)]
    fn install(
        &mut self,
        client: &Client,
        job: &Running,
        services: &Services,
    ) -> Result<(), String> {
        use crate::updates::handoff;
        let candidate = self.candidate.as_ref().ok_or("请重新检查更新")?;
        client.confirm_channel(candidate)?;
        let identity = handoff::confirmation(candidate, client.kind());
        let mut held = services
            .supervisor
            .try_lock()
            .map_err(|_| "网关正在执行其他操作，请稍后安装")?;
        let sup = held.as_mut().ok_or("网关仍在启动，请稍后安装")?;
        let download = self.download.take().ok_or("请先下载更新包")?;
        let result = handoff::install_confirmed(
            client,
            download,
            identity,
            &mut crate::gateway::update::UpdateDrain::new(sup),
            &job.stopping,
            &mut |step| *job.phase.lock().unwrap_or_else(|e| e.into_inner()) = step,
        );
        // 失败时也可能已停止并重建同端口网关，不能按地址相等复用旧回调。
        services.publish_gateway_status(sup.status());
        result
    }

    #[cfg(not(windows))]
    fn install(&mut self, _: &Client, _: &Running, _: &Services) -> Result<(), String> {
        Err("仅支持 Windows x64 安装".into())
    }
}
