//! 更新安装协调器。
//!
//! 输入是已经下载并验签的暂存更新包与用户的明确选择。检查更新、下载完成、
//! 取消和本次推迟都不会排空网关或启动安装。只有用户确认安装、并且确认绑定的
//! 版本、渠道、包种与包摘要仍与本机暂存包一致后，才会进入排空与交接。
//!
//! 本模块不执行文件或真实进程。排空、暂存包复核与清理、偏好保存、安装助手
//! 准备和交接全部通过最小 trait 注入。交接成功表示安装助手已接管暂存包，实际
//! 安装尚未完成；调用方只有在收到 [`InstallOutcome::HandedOff`] 后才允许原应用退出。

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 更新渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Preview,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Preview => "preview",
        }
    }
}

/// 更新包种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    Installer,
    Portable,
}

impl PackageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Installer => "installer",
            Self::Portable => "portable",
        }
    }
}

/// 用户看到的更新身份，也是确认安装必须绑定的四个字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateIdentity {
    pub version: String,
    pub channel: Channel,
    pub package: PackageKind,
    pub digest: String,
}

impl UpdateIdentity {
    pub fn new(
        version: impl Into<String>,
        channel: Channel,
        package: PackageKind,
        digest: impl Into<String>,
    ) -> Self {
        Self {
            version: version.into(),
            channel,
            package,
            digest: digest.into(),
        }
    }
}

/// 已下载的暂存包句柄。协调器持有它，交接成功时所有权转给安装助手。
#[derive(Clone, PartialEq, Eq)]
pub struct StagedPackage {
    id: String,
}

impl StagedPackage {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

impl fmt::Debug for StagedPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StagedPackage(<redacted>)")
    }
}

/// 暂存包复核与清理边界。
pub trait PackageStore {
    /// 对同一个暂存包重新核验身份、签名与摘要。
    fn verify(&mut self, package: &StagedPackage) -> Result<UpdateIdentity, String>;

    /// 放弃仍归协调器持有的暂存包。交接成功后不会再调用。
    fn discard(&mut self, package: StagedPackage) -> Result<(), String>;
}

/// 本次推迟的偏好保存边界。
pub trait UpdatePreferences {
    fn defer(&mut self, identity: &UpdateIdentity) -> Result<(), String>;
}

/// 排空租约，由网关实现签发，协调器只透传。
#[derive(Clone, PartialEq, Eq)]
pub struct DrainLease(String);

impl DrainLease {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn raw(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for DrainLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DrainLease(<redacted>)")
    }
}

/// 当前网关实例身份，用于识别等待期间的进程切换。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceId(String);

impl InstanceId {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn raw(&self) -> &str {
        self.0.as_str()
    }
}

/// 安装助手就绪凭证。
#[derive(Clone, PartialEq, Eq)]
pub struct HelperTicket(String);

impl HelperTicket {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn raw(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for HelperTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HelperTicket(<redacted>)")
    }
}

/// 网关排空边界。
pub trait GatewayDrain {
    fn instance(&self) -> InstanceId;

    /// 阻止新请求并取得排空租约。网关原本未运行时返回 `Ok(None)`。
    fn begin_drain(&mut self) -> Result<Option<DrainLease>, String>;

    /// 查询该租约下的在途请求数。
    fn in_flight(&mut self, lease: &DrainLease) -> Result<usize, String>;

    /// 取消排空并释放租约，恢复接收新请求。
    fn cancel_drain(&mut self, lease: &DrainLease) -> Result<(), String>;

    /// 零在途且检查点通过后停止旧服务。
    fn stop(&mut self, lease: &DrainLease) -> Result<(), String>;

    /// 把旧服务恢复到原先就绪状态。只在原本就绪时调用。
    fn restore(&mut self) -> Result<(), String>;
}

/// 守护/安装助手边界。
pub trait InstallHelper {
    /// 交接前确认助手已就绪。
    fn prepare(&mut self) -> Result<HelperTicket, String>;

    /// 把暂存包所有权交给助手并开始实际安装。
    /// 成功只表示交接完成，不代表安装完成；失败时归还暂存包。
    /// 协调器的最终复核与本次交接之间仍有窗口，助手必须自行绑定并核验已确认的字节。
    fn handoff(
        &mut self,
        ticket: HelperTicket,
        package: StagedPackage,
    ) -> Result<(), (StagedPackage, String)>;
}

/// 排空等待边界。
pub trait DrainWait {
    fn elapsed(&self) -> Duration;

    /// 等待到下一次轮询，最多 `remaining`。取消由协调器的取消标记表达。
    fn wait(&mut self, remaining: Duration);
}

/// 用户对已下载更新的明确选择。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserChoice {
    Cancel,
    Defer { identity: UpdateIdentity },
    Confirm { identity: UpdateIdentity },
}

/// 协调过程对外报告的状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallProgress {
    Verifying,
    Draining { in_flight: usize },
    Checkpoint,
    HelperPreparing,
    Stopping,
    HandingOff,
}

/// 脱敏后的失败类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyErrorKind {
    Cancelled,
    PreferenceSaveFailed,
    PackageVerifyFailed,
    ConfirmationMismatch,
    DrainBeginFailed,
    InFlightQueryFailed,
    DrainTimeout,
    InstanceChanged,
    PackageChanged,
    HelperNotReady,
    StopFailed,
    HandoffFailed,
}

/// 脱敏后的错误。回调返回的正文与路径不会出现在这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyError {
    kind: ApplyErrorKind,
}

impl ApplyError {
    pub fn new(kind: ApplyErrorKind) -> Self {
        Self { kind }
    }

    pub fn kind(self) -> ApplyErrorKind {
        self.kind
    }
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            ApplyErrorKind::Cancelled => "已取消更新安装",
            ApplyErrorKind::PreferenceSaveFailed => "无法保存本次推迟的选择",
            ApplyErrorKind::PackageVerifyFailed => "暂存更新包复核失败",
            ApplyErrorKind::ConfirmationMismatch => "确认的更新包与本机暂存包不一致",
            ApplyErrorKind::DrainBeginFailed => "无法开始排空网关请求",
            ApplyErrorKind::InFlightQueryFailed => "无法确认在途请求数",
            ApplyErrorKind::DrainTimeout => "等待在途请求结束超时",
            ApplyErrorKind::InstanceChanged => "网关实例在等待期间已切换",
            ApplyErrorKind::PackageChanged => "暂存更新包在等待期间已变化",
            ApplyErrorKind::HelperNotReady => "安装助手尚未就绪",
            ApplyErrorKind::StopFailed => "停止旧网关失败",
            ApplyErrorKind::HandoffFailed => "交接更新包失败",
        })
    }
}

impl std::error::Error for ApplyError {}

/// 失败后的恢复事实。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recovery {
    pub service_restored: bool,
    pub package_cleaned: bool,
}

impl Recovery {
    pub fn status(&self) -> RecoveryStatus {
        if !self.service_restored {
            RecoveryStatus::RollbackFailed
        } else if !self.package_cleaned {
            RecoveryStatus::CleanupFailed
        } else {
            RecoveryStatus::Restored
        }
    }
}

/// 失败后的恢复结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStatus {
    Restored,
    RollbackFailed,
    CleanupFailed,
}

/// 一次安装协调的最终结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    /// 已把暂存包交给助手；安装尚未完成，调用方现在可以退出原应用。
    HandedOff {
        identity: UpdateIdentity,
    },
    Cancelled {
        package: StagedPackage,
    },
    Deferred {
        package: StagedPackage,
    },
    Rejected {
        package: StagedPackage,
        error: ApplyError,
    },
    Aborted {
        error: ApplyError,
        recovery: Recovery,
    },
}

impl InstallOutcome {
    /// 只有交接成功后，调用方才允许原应用退出。
    pub fn allows_app_exit(&self) -> bool {
        matches!(self, Self::HandedOff { .. })
    }
}

/// 协调器需要的注入边界。
pub struct InstallContext<'a> {
    pub packages: &'a mut dyn PackageStore,
    pub gateway: &'a mut dyn GatewayDrain,
    pub helper: &'a mut dyn InstallHelper,
    pub preferences: &'a mut dyn UpdatePreferences,
    pub wait: &'a mut dyn DrainWait,
    pub cancel: &'a AtomicBool,
    pub drain_deadline: Duration,
}

/// 按用户明确选择协调一次更新安装。
pub fn install(
    context: &mut InstallContext<'_>,
    package: StagedPackage,
    choice: UserChoice,
    progress: &mut dyn FnMut(InstallProgress),
) -> InstallOutcome {
    let confirmed = match choice {
        UserChoice::Cancel => return InstallOutcome::Cancelled { package },
        UserChoice::Defer { identity } => {
            return match context.preferences.defer(&identity) {
                Ok(()) => InstallOutcome::Deferred { package },
                Err(_) => InstallOutcome::Rejected {
                    package,
                    error: ApplyError::new(ApplyErrorKind::PreferenceSaveFailed),
                },
            };
        }
        UserChoice::Confirm { identity } => identity,
    };
    if context.cancel.load(Ordering::Acquire) {
        return InstallOutcome::Cancelled { package };
    }
    progress(InstallProgress::Verifying);
    if context.cancel.load(Ordering::Acquire) {
        return InstallOutcome::Cancelled { package };
    }
    let verification = context.packages.verify(&package);
    if context.cancel.load(Ordering::Acquire) {
        return InstallOutcome::Cancelled { package };
    }
    let verified = match verification {
        Ok(identity) => identity,
        Err(_) => {
            return InstallOutcome::Rejected {
                package,
                error: ApplyError::new(ApplyErrorKind::PackageVerifyFailed),
            };
        }
    };
    if verified != confirmed {
        return InstallOutcome::Rejected {
            package,
            error: ApplyError::new(ApplyErrorKind::ConfirmationMismatch),
        };
    }
    let instance = context.gateway.instance();
    if context.cancel.load(Ordering::Acquire) {
        return InstallOutcome::Cancelled { package };
    }
    let lease = match context.gateway.begin_drain() {
        Ok(lease) => lease,
        Err(_) if context.cancel.load(Ordering::Acquire) => {
            return InstallOutcome::Cancelled { package };
        }
        Err(_) => {
            return InstallOutcome::Rejected {
                package,
                error: ApplyError::new(ApplyErrorKind::DrainBeginFailed),
            };
        }
    };
    let originally_running = lease.is_some();
    let mut abort_state = AbortState {
        lease,
        originally_running,
        instance_changed: false,
        stop_attempted: false,
    };
    if context.cancel.load(Ordering::Acquire) {
        if !originally_running {
            return InstallOutcome::Cancelled { package };
        }
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    if context.gateway.instance() != instance {
        abort_state.instance_changed = true;
        return abort(
            context,
            package,
            ApplyErrorKind::InstanceChanged,
            abort_state,
        );
    }
    if originally_running {
        let lease = abort_state
            .lease
            .as_ref()
            .expect("排空租约应在原本就绪时存在")
            .clone();
        let drain_started = context.wait.elapsed();
        loop {
            if context.cancel.load(Ordering::Acquire) {
                return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
            }
            let elapsed = context.wait.elapsed().saturating_sub(drain_started);
            if elapsed >= context.drain_deadline {
                return abort(context, package, ApplyErrorKind::DrainTimeout, abort_state);
            }
            if context.gateway.instance() != instance {
                abort_state.instance_changed = true;
                return abort(
                    context,
                    package,
                    ApplyErrorKind::InstanceChanged,
                    abort_state,
                );
            }
            let in_flight_result = context.gateway.in_flight(&lease);
            if context.cancel.load(Ordering::Acquire) {
                return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
            }
            let in_flight = match in_flight_result {
                Ok(count) => count,
                Err(_) => {
                    return abort(
                        context,
                        package,
                        ApplyErrorKind::InFlightQueryFailed,
                        abort_state,
                    );
                }
            };
            progress(InstallProgress::Draining { in_flight });
            if context.cancel.load(Ordering::Acquire) {
                return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
            }
            if in_flight == 0 {
                break;
            }
            let elapsed = context.wait.elapsed().saturating_sub(drain_started);
            if elapsed >= context.drain_deadline {
                return abort(context, package, ApplyErrorKind::DrainTimeout, abort_state);
            }
            context.wait.wait(context.drain_deadline - elapsed);
        }
    }
    progress(InstallProgress::Checkpoint);
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    let checkpoint_result = context.packages.verify(&package);
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    let checkpoint_identity = match checkpoint_result {
        Ok(identity) => identity,
        Err(_) => {
            return abort(
                context,
                package,
                ApplyErrorKind::PackageVerifyFailed,
                abort_state,
            );
        }
    };
    if checkpoint_identity != confirmed {
        return abort(
            context,
            package,
            ApplyErrorKind::PackageChanged,
            abort_state,
        );
    }
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    if context.gateway.instance() != instance {
        abort_state.instance_changed = true;
        return abort(
            context,
            package,
            ApplyErrorKind::InstanceChanged,
            abort_state,
        );
    }
    progress(InstallProgress::HelperPreparing);
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    if context.gateway.instance() != instance {
        abort_state.instance_changed = true;
        return abort(
            context,
            package,
            ApplyErrorKind::InstanceChanged,
            abort_state,
        );
    }
    let prepare_result = context.helper.prepare();
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    if context.gateway.instance() != instance {
        abort_state.instance_changed = true;
        return abort(
            context,
            package,
            ApplyErrorKind::InstanceChanged,
            abort_state,
        );
    }
    let ticket = match prepare_result {
        Ok(ticket) => ticket,
        Err(_) => {
            return abort(
                context,
                package,
                ApplyErrorKind::HelperNotReady,
                abort_state,
            );
        }
    };
    if originally_running {
        progress(InstallProgress::Stopping);
        if context.cancel.load(Ordering::Acquire) {
            return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
        }
        if context.gateway.instance() != instance {
            abort_state.instance_changed = true;
            return abort(
                context,
                package,
                ApplyErrorKind::InstanceChanged,
                abort_state,
            );
        }
        abort_state.stop_attempted = true;
        let lease = abort_state
            .lease
            .as_ref()
            .expect("排空租约应在原本就绪时存在")
            .clone();
        let stop_result = context.gateway.stop(&lease);
        let instance_changed = context.gateway.instance() != instance;
        if instance_changed {
            abort_state.instance_changed = true;
        }
        if context.cancel.load(Ordering::Acquire) {
            return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
        }
        if instance_changed {
            return abort(
                context,
                package,
                ApplyErrorKind::InstanceChanged,
                abort_state,
            );
        }
        if stop_result.is_err() {
            return abort(context, package, ApplyErrorKind::StopFailed, abort_state);
        }
    }
    progress(InstallProgress::HandingOff);
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    if context.gateway.instance() != instance {
        abort_state.instance_changed = true;
        return abort(
            context,
            package,
            ApplyErrorKind::InstanceChanged,
            abort_state,
        );
    }
    let handoff_verification = context.packages.verify(&package);
    if context.cancel.load(Ordering::Acquire) {
        return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
    }
    if context.gateway.instance() != instance {
        abort_state.instance_changed = true;
        return abort(
            context,
            package,
            ApplyErrorKind::InstanceChanged,
            abort_state,
        );
    }
    let handoff_identity = match handoff_verification {
        Ok(identity) => identity,
        Err(_) => {
            return abort(
                context,
                package,
                ApplyErrorKind::PackageVerifyFailed,
                abort_state,
            );
        }
    };
    if handoff_identity != confirmed {
        return abort(
            context,
            package,
            ApplyErrorKind::PackageChanged,
            abort_state,
        );
    }
    match context.helper.handoff(ticket, package) {
        Ok(()) => InstallOutcome::HandedOff {
            identity: confirmed,
        },
        Err((package, _)) => {
            let instance_changed = context.gateway.instance() != instance;
            if instance_changed {
                abort_state.instance_changed = true;
            }
            if context.cancel.load(Ordering::Acquire) {
                return abort(context, package, ApplyErrorKind::Cancelled, abort_state);
            }
            if instance_changed {
                return abort(
                    context,
                    package,
                    ApplyErrorKind::InstanceChanged,
                    abort_state,
                );
            }
            abort(context, package, ApplyErrorKind::HandoffFailed, abort_state)
        }
    }
}

struct AbortState {
    lease: Option<DrainLease>,
    originally_running: bool,
    instance_changed: bool,
    stop_attempted: bool,
}

fn abort(
    context: &mut InstallContext<'_>,
    package: StagedPackage,
    kind: ApplyErrorKind,
    state: AbortState,
) -> InstallOutcome {
    let service_restored = if !state.originally_running {
        true
    } else if state.instance_changed {
        if let Some(lease) = state.lease.as_ref() {
            let _ = context.gateway.cancel_drain(lease);
        }
        true
    } else if state.stop_attempted {
        context.gateway.restore().is_ok()
    } else if let Some(lease) = state.lease.as_ref() {
        context.gateway.cancel_drain(lease).is_ok()
    } else {
        true
    };
    let package_cleaned = context.packages.discard(package).is_ok();
    InstallOutcome::Aborted {
        error: ApplyError::new(kind),
        recovery: Recovery {
            service_restored,
            package_cleaned,
        },
    }
}
