use super::*;

pub(crate) struct Drain {
    lease: String,
    base: String,
    token: ControlToken,
    started: Instant,
}

impl GatewaySupervisor {
    /// Only the stopped desktop instance owns these paths. Keep the marker
    /// across restarts until an explicit sign-in has verified a new session.
    pub(crate) fn clear_login(&mut self) -> Result<(), String> {
        if self.child.is_some() || !matches!(self.state, GatewayState::Stopped) {
            return Err("网关尚未停止，未清除登录资料".into());
        }
        let p = &self.paths;
        if p.profile_dir != p.instance_dir.join("profile")
            || p.token != p.instance_dir.join("token.json")
        {
            return Err("实例路径不匹配".into());
        }
        std::fs::write(p.instance_dir.join("signed-out"), b"1")
            .map_err(|e| format!("无法保存退出状态：{e}"))?;
        self.credentials = None;
        crate::account::clear(&crate::account::credentials_path(&p.app_data))?;
        crate::account::clear(&p.token)?;
        match std::fs::remove_dir_all(&p.profile_dir) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("清除本实例浏览器会话失败：{e}")),
        }
        p.ensure_dirs()
    }

    pub(crate) fn begin_drain(&mut self) -> Result<Option<Drain>, String> {
        if self.child.is_none() && !matches!(self.state, GatewayState::Running { .. }) {
            return Ok(None);
        }
        let token = self
            .token
            .clone()
            .map(Ok)
            .unwrap_or_else(|| load_control_token(&self.paths.control_token))?;
        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes).map_err(|e| format!("创建维护租约失败：{e}"))?;
        Ok(Some(Drain {
            lease: bytes.iter().map(|v| format!("{v:02x}")).collect(),
            base: self.base_url(),
            token,
            started: Instant::now(),
        }))
    }
    pub(crate) fn poll_drain(
        &mut self,
        drain: &Drain,
        preview: bool,
        cancelled: &std::sync::atomic::AtomicBool,
        before_commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<usize, String> {
        let send = |action| {
            self.http
                .port_switch_drain(&drain.base, &drain.token, &drain.lease, action)
        };
        let cancel = || send(DrainAction::Cancel).map_err(|e| format!("无法确认恢复接单：{e}"));
        if self.base_url() != drain.base {
            cancel()?;
            return Err("网关端口已变更，已取消维护".into());
        }
        let ensure_active = || -> Result<(), String> {
            if drain.started.elapsed() >= DRAIN_TIMEOUT {
                cancel()?;
                return Err("等待请求完成超时，已取消维护".into());
            }
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                cancel()?;
                return Err("已取消维护".into());
            }
            Ok(())
        };
        let result = send(DrainAction::Wait);
        ensure_active()?;
        match result {
            Err(e) => {
                cancel()?;
                Err(format!("无法确认在途请求数：{e}"))
            }
            Ok(0) => {
                if let Err(reason) = before_commit() {
                    cancel()?;
                    return Err(reason);
                }
                ensure_active()?;
                let commit = send(DrainAction::Commit);
                if commit.is_err() {
                    let _ = cancel();
                }
                let committed = commit.is_ok();
                let status =
                    self.wait_until_stopped(StopReason::UserRequested, commit.err(), committed);
                if matches!(status.state, GatewayState::Stopped) {
                    Ok(0)
                } else {
                    Err(status.state.detail())
                }
            }
            Ok(n) => {
                if preview {
                    cancel()?;
                }
                Ok(n)
            }
        }
    }
}
