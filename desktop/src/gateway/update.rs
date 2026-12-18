use super::*;
use ring::digest::{digest, Context, SHA256};
use std::time::Instant;

const DRAIN_LEASE_TTL: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, PartialEq, Eq)]
enum BindingKind {
    Managed(u32),
    Attached,
    Stopped,
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BindingSnapshot {
    port: u16,
    base_url: String,
    token_digest: Option<String>,
    kind: BindingKind,
}

impl BindingSnapshot {
    fn is_running(&self) -> bool {
        matches!(self.kind, BindingKind::Managed(_) | BindingKind::Attached)
    }

    fn is_stopped(&self) -> bool {
        self.kind == BindingKind::Stopped
    }

    fn has_same_transport(&self, other: &Self) -> bool {
        self.port == other.port
            && self.base_url == other.base_url
            && self.token_digest == other.token_digest
    }
}

struct ActiveLease {
    raw: String,
    snapshot: BindingSnapshot,
    wait_zero: bool,
    last_wait_at: Instant,
}

/// 更新协调器使用的桌面网关排空适配。
///
/// 适配器持有 supervisor 的独占借用。控制器负责等待循环、超时和取消；本模块的每个
/// 方法最多发送一次 `Wait` 主查询，并在每次 `Wait`、`Commit`、`Cancel` 前立即核实
/// 当前端口仍属于原实例。
pub struct UpdateDrain<'a> {
    supervisor: &'a mut GatewaySupervisor,
    original: BindingSnapshot,
    instance_id: String,
    accepted_live: Option<BindingSnapshot>,
    originally_running: bool,
    controlled_stop: bool,
    commit_uncertain: bool,
    lease: Option<ActiveLease>,
}

impl<'a> UpdateDrain<'a> {
    pub fn new(supervisor: &'a mut GatewaySupervisor) -> Self {
        let original = capture_snapshot(supervisor);
        let instance_id = instance_label(&original);
        let accepted_live = original.is_running().then(|| original.clone());
        Self {
            supervisor,
            original,
            instance_id,
            accepted_live,
            originally_running: false,
            controlled_stop: false,
            commit_uncertain: false,
            lease: None,
        }
    }

    /// 返回不含控制令牌的实例绑定。受控停机期间保持原绑定不变。
    pub fn instance(&self) -> String {
        let current = self.current_snapshot();
        if current == self.original {
            match self.original.kind {
                BindingKind::Managed(_) | BindingKind::Attached => {
                    if self.supervisor.instance_health().is_ok() {
                        return self.instance_id.clone();
                    }
                    return unconfirmed_label(&current);
                }
                BindingKind::Stopped => {
                    if self.port_is_free() {
                        return self.instance_id.clone();
                    }
                    return unconfirmed_label(&current);
                }
                BindingKind::Unknown(_) => return self.instance_id.clone(),
            }
        }
        if let Some(live) = self.accepted_live.as_ref() {
            if current == *live && self.supervisor.instance_health().is_ok() {
                return self.instance_id.clone();
            }
        }
        if self.controlled_stop
            && current.is_stopped()
            && current.has_same_transport(&self.original)
            && self.supervisor.child.is_none()
            && self.port_is_free()
        {
            return self.instance_id.clone();
        }
        unconfirmed_label(&current)
    }

    /// 阻止新请求并取得排空租约。原本已停止且端口空闲时返回 `Ok(None)`。
    pub fn begin_drain(&mut self) -> Result<Option<String>, String> {
        if self.lease.is_some() {
            return Err("已有排空租约，拒绝重复开始".to_string());
        }
        let current = capture_snapshot(self.supervisor);
        if current != self.original {
            return Err("网关实例快照已过期，拒绝开始排空".to_string());
        }
        match self.original.kind.clone() {
            BindingKind::Stopped => {
                if self.supervisor.child.is_some() {
                    return Err("网关状态不明，拒绝开始排空".to_string());
                }
                if !self.port_is_free() {
                    return Err("网关端口被占用或归属不明，拒绝开始排空".to_string());
                }
                self.originally_running = false;
                self.controlled_stop = false;
                self.commit_uncertain = false;
                self.accepted_live = None;
                Ok(None)
            }
            BindingKind::Managed(_) | BindingKind::Attached => {
                let lease = new_lease()?;
                let original = self.original.clone();
                self.originally_running = true;
                let token = self.verified_running(&original)?;
                let wait_started = Instant::now();
                let count = match self.supervisor.http.port_switch_drain(
                    &original.base_url,
                    &token,
                    &lease,
                    DrainAction::Wait,
                ) {
                    Ok(count) => count,
                    Err(error) => {
                        let mut message = format!("无法开始排空：{error}");
                        let mut lease_maybe_active = false;
                        if lease_is_fresh(wait_started, Instant::now()) {
                            match self.verified_running(&original) {
                                Ok(_) => {
                                    if lease_is_fresh(wait_started, Instant::now()) {
                                        match self.supervisor.http.port_switch_drain(
                                            &original.base_url,
                                            &token,
                                            &lease,
                                            DrainAction::Cancel,
                                        ) {
                                            Ok(_) => message.push_str("；已取消排空"),
                                            Err(cancel_error) => {
                                                lease_maybe_active = true;
                                                message.push_str(&format!(
                                                    "；取消排空失败：{cancel_error}"
                                                ));
                                            }
                                        }
                                    } else {
                                        lease_maybe_active = true;
                                    }
                                }
                                Err(owner_error) => {
                                    lease_maybe_active = true;
                                    message.push_str(&format!(
                                        "；未确认原实例归属，未发送取消排空（{owner_error}）"
                                    ));
                                }
                            }
                        } else {
                            lease_maybe_active = true;
                        }
                        if lease_maybe_active {
                            self.lease = Some(ActiveLease {
                                raw: lease,
                                snapshot: original,
                                wait_zero: false,
                                last_wait_at: wait_started,
                            });
                        }
                        return Err(message);
                    }
                };
                self.controlled_stop = false;
                self.commit_uncertain = false;
                self.accepted_live = Some(original.clone());
                self.lease = Some(ActiveLease {
                    raw: lease.clone(),
                    snapshot: original,
                    wait_zero: count == 0,
                    last_wait_at: wait_started,
                });
                Ok(Some(lease))
            }
            BindingKind::Unknown(_) => Err("网关状态不明，拒绝开始排空".to_string()),
        }
    }

    /// 查询该租约下的在途请求数。每次调用最多发送一次 `Wait`。
    pub fn in_flight(&mut self, lease: &str) -> Result<usize, String> {
        let snapshot = {
            let active = self.checked_lease(lease)?;
            if !lease_is_fresh(active.last_wait_at, Instant::now()) {
                return Err("排空租约快照已过期，拒绝查询在途请求".to_string());
            }
            active.snapshot.clone()
        };
        let token = self.verified_running(&snapshot)?;
        let wait_started = Instant::now();
        let result = self.supervisor.http.port_switch_drain(
            &snapshot.base_url,
            &token,
            lease,
            DrainAction::Wait,
        );
        if let Some(active) = self.lease.as_mut() {
            match &result {
                Ok(count) => {
                    active.wait_zero = *count == 0;
                    active.last_wait_at = wait_started;
                }
                Err(_) => active.wait_zero = false,
            }
        }
        result.map_err(|error| format!("无法确认在途请求数：{error}"))
    }

    /// 取消排空并恢复接收新请求。取消失败会明确返回。
    pub fn cancel_drain(&mut self, lease: &str) -> Result<(), String> {
        let snapshot = {
            let active = self.checked_lease(lease)?;
            if !lease_is_fresh(active.last_wait_at, Instant::now()) {
                return Err("排空租约快照已过期，拒绝取消排空".to_string());
            }
            active.snapshot.clone()
        };
        let token = self.verified_running(&snapshot)?;
        self.ensure_lease_fresh(lease, "拒绝取消排空")?;
        self.supervisor
            .http
            .port_switch_drain(&snapshot.base_url, &token, lease, DrainAction::Cancel)
            .map_err(|error| format!("取消排空失败：{error}"))?;
        self.lease = None;
        Ok(())
    }

    /// 仅在已观察到 `Wait=0` 后提交停止，并确认旧实例实际退出。
    pub fn stop(&mut self, lease: &str) -> Result<(), String> {
        let (snapshot, last_wait_at) = {
            let active = self.checked_lease(lease)?;
            if !active.wait_zero {
                return Err("尚未确认在途请求为 0，拒绝停止网关".to_string());
            }
            if !lease_is_fresh(active.last_wait_at, Instant::now()) {
                return Err("排空租约快照已过期，拒绝停止网关".to_string());
            }
            (active.snapshot.clone(), active.last_wait_at)
        };
        let token = self.verified_running(&snapshot)?;
        self.ensure_lease_fresh(lease, "拒绝停止网关")?;
        let commit = self.supervisor.http.port_switch_drain(
            &snapshot.base_url,
            &token,
            lease,
            DrainAction::Commit,
        );
        self.lease = None;
        self.commit_uncertain = true;
        match commit {
            Ok(_) => self.confirm_stop_after_commit(&snapshot),
            Err(error) => self.handle_commit_error(&snapshot, &token, lease, last_wait_at, error),
        }
    }

    /// 恢复原网关。只在原本运行、归属已确认且实例未更换时执行，不重复启动。
    pub fn restore(&mut self) -> Result<(), String> {
        if !self.originally_running {
            return Ok(());
        }
        if self.commit_uncertain {
            return Err("旧网关停止结果无法确认，拒绝重复启动".to_string());
        }
        if self.controlled_stop {
            let current = capture_snapshot(self.supervisor);
            if !current.is_stopped()
                || !current.has_same_transport(&self.original)
                || self.supervisor.child.is_some()
                || !self.port_is_free()
            {
                return Err("网关实例已变化或端口被占用，拒绝重复启动".to_string());
            }
            let started = self.supervisor.start_or_attach();
            if !matches!(
                started.state,
                GatewayState::Running {
                    ownership: Ownership::Managed
                }
            ) {
                return Err(format!("恢复网关失败：{}", started.state.detail()));
            }
            let restored = capture_snapshot(self.supervisor);
            if !restored.is_running() || !restored.has_same_transport(&self.original) {
                return Err("恢复后的网关不是原实例".to_string());
            }
            self.accepted_live = Some(restored);
            self.controlled_stop = false;
            return Ok(());
        }
        let current = capture_snapshot(self.supervisor);
        if !current.is_running()
            || !current.has_same_transport(&self.original)
            || self.accepted_live.as_ref() != Some(&current)
        {
            return Err("网关实例已变化，拒绝恢复".to_string());
        }
        self.check_managed_child(&current.kind, "恢复")?;
        let token = self
            .supervisor
            .token
            .clone()
            .ok_or_else(|| "控制令牌不可用".to_string())?;
        if token_digest(&token) != self.original.token_digest.as_deref().unwrap_or("") {
            return Err("网关控制令牌已变化，拒绝恢复".to_string());
        }
        if let Err(error) = self.supervisor.instance_health() {
            if self.supervisor.has_attachment() {
                self.supervisor.unconfirmed_attachment();
            }
            return Err(format!("无法确认原网关实例归属：{error}"));
        }
        self.check_managed_child(&current.kind, "恢复")?;
        if let Some(active) = self.lease.take() {
            if lease_is_fresh(active.last_wait_at, Instant::now()) {
                if let Err(error) = self.supervisor.http.port_switch_drain(
                    &self.original.base_url,
                    &token,
                    &active.raw,
                    DrainAction::Cancel,
                ) {
                    self.lease = Some(active);
                    return Err(format!("取消排空失败：{error}"));
                }
            }
        }
        let ownership = if self.supervisor.child.is_some() {
            Ownership::Managed
        } else {
            Ownership::Attached
        };
        self.supervisor.state = GatewayState::Running { ownership };
        self.accepted_live = Some(current);
        Ok(())
    }

    fn current_snapshot(&self) -> BindingSnapshot {
        capture_snapshot(self.supervisor)
    }

    fn port_is_free(&self) -> bool {
        port_available(self.supervisor.port).is_ok()
            && self
                .supervisor
                .http
                .listener_down(&self.supervisor.base_url())
    }

    fn checked_lease(&self, raw: &str) -> Result<&ActiveLease, String> {
        let active = self
            .lease
            .as_ref()
            .ok_or_else(|| "排空租约不存在或已结束".to_string())?;
        if active.raw != raw {
            return Err("排空租约不匹配，拒绝发送管理请求".to_string());
        }
        Ok(active)
    }

    fn ensure_lease_fresh(&self, lease: &str, action: &str) -> Result<(), String> {
        let active = self.checked_lease(lease)?;
        if !lease_is_fresh(active.last_wait_at, Instant::now()) {
            return Err(format!("排空租约快照已过期，{action}"));
        }
        Ok(())
    }

    fn check_managed_child(&mut self, kind: &BindingKind, action: &str) -> Result<(), String> {
        match kind {
            BindingKind::Managed(expected_pid) => {
                let child = self
                    .supervisor
                    .child
                    .as_mut()
                    .ok_or_else(|| format!("网关子进程归属不明，拒绝{action}"))?;
                if child.id() != *expected_pid {
                    return Err(format!("网关子进程已更换，拒绝{action}"));
                }
                match child.try_wait() {
                    Ok(None) => Ok(()),
                    Ok(Some(_)) => Err(format!("网关子进程已退出，拒绝{action}")),
                    Err(error) => Err(format!("无法确认网关子进程状态：{error}")),
                }
            }
            BindingKind::Attached => {
                if self.supervisor.child.is_some() {
                    return Err(format!("网关子进程归属不一致，拒绝{action}"));
                }
                Ok(())
            }
            BindingKind::Stopped | BindingKind::Unknown(_) => {
                Err(format!("网关状态不明，拒绝{action}"))
            }
        }
    }

    fn verified_running(&mut self, expected: &BindingSnapshot) -> Result<ControlToken, String> {
        let current = capture_snapshot(self.supervisor);
        if current != *expected {
            return Err("网关实例快照已过期，拒绝发送管理请求".to_string());
        }
        if !matches!(self.supervisor.state, GatewayState::Running { .. }) {
            return Err("网关状态不明，拒绝发送管理请求".to_string());
        }
        let token = self
            .supervisor
            .token
            .clone()
            .ok_or_else(|| "控制令牌不可用".to_string())?;
        if token_digest(&token) != expected.token_digest.as_deref().unwrap_or("") {
            return Err("网关控制令牌与快照不一致，拒绝发送管理请求".to_string());
        }
        self.check_managed_child(&expected.kind, "发送管理请求")?;
        if let Err(error) = self.supervisor.instance_health() {
            if self.supervisor.has_attachment() {
                self.supervisor.unconfirmed_attachment();
            }
            return Err(format!("无法确认当前网关实例归属：{error}"));
        }
        self.check_managed_child(&expected.kind, "发送管理请求")?;
        Ok(token)
    }

    fn confirm_stop_after_commit(&mut self, snapshot: &BindingSnapshot) -> Result<(), String> {
        let status = self
            .supervisor
            .wait_until_stopped(StopReason::UserRequested, None, false);
        if !matches!(status.state, GatewayState::Stopped) {
            self.commit_uncertain = true;
            return Err(format!("停止旧网关失败：{}", status.state.detail()));
        }
        self.finish_confirmed_stop(snapshot)
    }

    fn handle_commit_error(
        &mut self,
        snapshot: &BindingSnapshot,
        token: &ControlToken,
        lease: &str,
        last_wait_at: Instant,
        commit_error: String,
    ) -> Result<(), String> {
        self.commit_uncertain = true;
        if let BindingKind::Managed(expected_pid) = snapshot.kind {
            let child_exited = match self.supervisor.child.as_mut() {
                Some(child) if child.id() == expected_pid => match child.try_wait() {
                    Ok(None) => false,
                    Ok(Some(_)) => true,
                    Err(error) => {
                        self.mark_stop_failed(format!("等待旧网关进程失败：{error}"));
                        return Err(format!(
                            "停止旧网关失败：提交响应丢失（{commit_error}），等待进程失败（{error}）"
                        ));
                    }
                },
                _ => {
                    self.mark_stop_failed("旧网关子进程归属已变化".to_string());
                    return Err(format!(
                        "停止旧网关失败：提交响应丢失（{commit_error}），子进程归属已变化"
                    ));
                }
            };
            if child_exited {
                self.supervisor.child = None;
                return self.finish_confirmed_stop(snapshot);
            }
            let mut cancel_error = None;
            if self.verify_owner(snapshot, token).is_ok()
                && lease_is_fresh(last_wait_at, Instant::now())
            {
                match self.supervisor.http.port_switch_drain(
                    &snapshot.base_url,
                    token,
                    lease,
                    DrainAction::Cancel,
                ) {
                    Ok(_) => {
                        self.commit_uncertain = false;
                        return Err(format!(
                            "停止旧网关失败：提交响应丢失（{commit_error}），已取消排空恢复接单"
                        ));
                    }
                    Err(error) => cancel_error = Some(error),
                }
            }
            return match self.supervisor.wait_for_exit(STOP_TIMEOUT) {
                ExitWait::Exited(_) => {
                    self.supervisor.child = None;
                    self.finish_confirmed_stop(snapshot)
                }
                ExitWait::TimedOut => {
                    let error = commit_wait_error(
                        &commit_error,
                        cancel_error.as_deref(),
                        "无法确认进程退出",
                    );
                    self.mark_stop_failed(error.clone());
                    Err(error)
                }
                ExitWait::Failed(error) => {
                    let tail = format!("等待进程失败（{error}）");
                    let error = commit_wait_error(&commit_error, cancel_error.as_deref(), &tail);
                    self.mark_stop_failed(error.clone());
                    Err(error)
                }
            };
        }
        if snapshot.kind == BindingKind::Attached {
            let mut cancel_error = None;
            if self.verify_owner(snapshot, token).is_ok()
                && lease_is_fresh(last_wait_at, Instant::now())
            {
                match self.supervisor.http.port_switch_drain(
                    &snapshot.base_url,
                    token,
                    lease,
                    DrainAction::Cancel,
                ) {
                    Ok(_) => {
                        self.commit_uncertain = false;
                        return Err(format!(
                            "停止旧网关失败：提交响应丢失（{commit_error}），已取消排空恢复接单"
                        ));
                    }
                    Err(error) => cancel_error = Some(error),
                }
            }
            if self.supervisor.wait_for_health_down(STOP_TIMEOUT, true) {
                return self.finish_confirmed_stop(snapshot);
            }
            let error =
                commit_wait_error(&commit_error, cancel_error.as_deref(), "无法确认进程退出");
            self.mark_stop_failed(error.clone());
            return Err(error);
        }
        self.mark_stop_failed("网关实例状态不明".to_string());
        Err(format!(
            "停止旧网关失败：提交响应丢失（{commit_error}），实例状态不明"
        ))
    }

    fn verify_owner(
        &mut self,
        snapshot: &BindingSnapshot,
        token: &ControlToken,
    ) -> Result<(), String> {
        let current = capture_snapshot(self.supervisor);
        if current != *snapshot {
            return Err("网关实例快照已过期".to_string());
        }
        if !matches!(self.supervisor.state, GatewayState::Running { .. }) {
            return Err("网关状态不明".to_string());
        }
        if token_digest(token) != snapshot.token_digest.as_deref().unwrap_or("") {
            return Err("网关控制令牌与快照不一致".to_string());
        }
        self.check_managed_child(&snapshot.kind, "发送管理请求")?;
        if let Err(error) = self.supervisor.instance_health() {
            if self.supervisor.has_attachment() {
                self.supervisor.unconfirmed_attachment();
            }
            return Err(format!("无法确认当前网关实例归属：{error}"));
        }
        self.check_managed_child(&snapshot.kind, "发送管理请求")?;
        Ok(())
    }

    fn finish_confirmed_stop(&mut self, snapshot: &BindingSnapshot) -> Result<(), String> {
        if !self.port_is_free() {
            self.mark_stop_failed("网关端口仍被占用，无法确认停止".to_string());
            return Err("停止旧网关失败：端口仍被占用".to_string());
        }
        self.supervisor.child = None;
        self.supervisor.state = GatewayState::Stopped;
        self.controlled_stop = true;
        self.accepted_live = None;
        self.commit_uncertain = false;
        self.lease = None;
        self.supervisor.append_log(
            "stop",
            serde_json::json!({
                "port": snapshot.port,
                "reason": StopReason::UserRequested.as_str(),
                "forced": false,
                "exit": "confirmed",
            }),
        );
        Ok(())
    }

    fn mark_stop_failed(&mut self, reason: String) {
        self.supervisor.state = GatewayState::StopFailed { reason };
    }
}

fn capture_snapshot(supervisor: &GatewaySupervisor) -> BindingSnapshot {
    let token_digest = supervisor.token.as_ref().map(token_digest);
    let kind = match (&supervisor.state, supervisor.child.as_ref()) {
        (
            GatewayState::Running {
                ownership: Ownership::Managed,
            },
            Some(child),
        )
        | (GatewayState::Starting, Some(child))
        | (GatewayState::HealthTimeout { .. }, Some(child))
        | (GatewayState::StopFailed { .. }, Some(child)) => BindingKind::Managed(child.id()),
        (
            GatewayState::Running {
                ownership: Ownership::Attached,
            },
            None,
        )
        | (GatewayState::HealthTimeout { .. }, None)
        | (GatewayState::StopFailed { .. }, None)
            if token_digest.is_some() =>
        {
            BindingKind::Attached
        }
        (GatewayState::Stopped, None) => BindingKind::Stopped,
        (state, child) => BindingKind::Unknown(format!(
            "{}:{}",
            state.value(),
            child.map(|child| child.id()).unwrap_or(0)
        )),
    };
    BindingSnapshot {
        port: supervisor.port,
        base_url: supervisor.base_url(),
        token_digest,
        kind,
    }
}

fn new_lease() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|error| format!("创建排空租约失败：{error}"))?;
    Ok(hex_bytes(&bytes))
}

fn token_digest(token: &ControlToken) -> String {
    let digest = digest(&SHA256, token.expose().as_bytes());
    hex_bytes(digest.as_ref())
}

fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn instance_label(snapshot: &BindingSnapshot) -> String {
    let mut context = Context::new(&SHA256);
    context.update(b"um-desktop-update-instance-v1\0");
    context.update(&snapshot.port.to_be_bytes());
    context.update(b"\0");
    context.update(snapshot.base_url.as_bytes());
    context.update(b"\0");
    context.update(snapshot.token_digest.as_deref().unwrap_or("").as_bytes());
    context.update(b"\0");
    match &snapshot.kind {
        BindingKind::Managed(pid) => {
            context.update(b"managed\0");
            context.update(&pid.to_be_bytes());
        }
        BindingKind::Attached => context.update(b"attached\0"),
        BindingKind::Stopped => context.update(b"stopped\0"),
        BindingKind::Unknown(reason) => {
            context.update(b"unknown\0");
            context.update(reason.as_bytes());
        }
    }
    let digest = context.finish();
    format!(
        "gateway-{}-{}",
        snapshot.port,
        hex_bytes(&digest.as_ref()[..16])
    )
}

fn unconfirmed_label(snapshot: &BindingSnapshot) -> String {
    format!("unconfirmed-{}", instance_label(snapshot))
}

fn lease_is_fresh(last_wait_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_wait_at) < DRAIN_LEASE_TTL
}

fn commit_wait_error(commit_error: &str, cancel_error: Option<&str>, tail: &str) -> String {
    match cancel_error {
        Some(cancel_error) => format!(
            "停止旧网关失败：提交响应丢失（{commit_error}），取消排空失败（{cancel_error}），{tail}"
        ),
        None => format!("停止旧网关失败：提交响应丢失（{commit_error}），{tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_snapshot_expires_with_the_gateway_lease() {
        let now = Instant::now();
        assert!(lease_is_fresh(now, now));
        assert!(!lease_is_fresh(now - DRAIN_LEASE_TTL, now));
    }
}
