use super::*;
use crate::gateway::{Drain, DRAIN_POLL_INTERVAL};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Operation {
    Stop,
    Restart,
    Quit,
    SignOut,
    Change,
}
impl Operation {
    fn title(self) -> &'static str {
        match self {
            Self::Stop => "停止网关",
            Self::Restart => "重启网关",
            Self::Change => "更换账号",
            Self::SignOut => "退出登录",
            Self::Quit => "退出并停止网关",
        }
    }
}
pub(super) enum Protection {
    Checking,
    Choice(usize),
    Waiting(usize, Arc<AtomicBool>),
    Error(String),
}
#[derive(Clone, Copy)]
enum Mode {
    Check,
    Wait,
    Force,
}

impl OverviewPage {
    pub(crate) fn change_verified(
        &mut self,
        next: crate::gateway::change::Candidate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.protection.is_some() {
            return Err("正在执行网关维护，已取消更换".into());
        }
        self.candidate = Some(Arc::new(next));
        self.protect(Operation::Change, window, cx);
        Ok(())
    }

    pub(crate) fn protect(&mut self, op: Operation, window: &mut Window, cx: &mut Context<Self>) {
        if self.protection.is_some() {
            return;
        }
        self.protection = Some(Protection::Checking);
        let weak = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let dialog = dialog
                .title(op.title())
                .width(px(420.))
                .keyboard(false)
                .close_button(false)
                .overlay_closable(false);
            let Some(page) = weak.upgrade() else {
                return dialog;
            };
            let mut body = v_flex().gap_3();
            let mut actions = h_flex().gap_2().flex_wrap();
            match page.read(cx).protection.as_ref() {
                Some(Protection::Choice(count)) => {
                    let impact =
                        format!("有 {count} 个请求正在处理。立即中断会截断正在生成的回答。");
                    body = body
                        .child(
                            div()
                                .id("maintenance-impact")
                                .test_support()
                                .aria_label(impact.clone())
                                .child(impact),
                        )
                        .child(
                            div()
                                .id("maintenance-choice")
                                .test_support()
                                .aria_label("等待请求完成")
                                .child("等待请求完成"),
                        );
                    for (id, label, mode) in [
                        ("maintenance-apply", op.title(), Mode::Wait),
                        ("maintenance-force", "立即中断", Mode::Force),
                    ] {
                        let page = page.clone();
                        let btn = Button::new(id).label(label).on_click(move |_, window, cx| {
                            page.update(cx, |page, cx| page.run_protection(op, mode, window, cx));
                        });
                        actions = actions.child(if matches!(mode, Mode::Wait) {
                            btn.primary()
                        } else {
                            btn.danger()
                        });
                    }
                }
                Some(Protection::Waiting(n, _)) => {
                    let msg = format!("正在等待 {n} 个请求完成，暂停接收新请求");
                    body = body.child(
                        div()
                            .id("maintenance-progress")
                            .test_support()
                            .aria_label(msg.clone())
                            .child(msg),
                    );
                }
                Some(Protection::Error(e)) => body = body.child(e.clone()),
                _ => return dialog.child("正在检查在途请求…"),
            }
            let cancel =
                Button::new("maintenance-cancel")
                    .label("取消")
                    .on_click(move |_, window, cx| {
                        page.update(cx, |page, cx| {
                            if let Some(Protection::Waiting(_, flag)) = &page.protection {
                                flag.store(true, Ordering::Release);
                                page.protection = Some(Protection::Checking);
                            } else {
                                page.candidate = None;
                                page.protection = None;
                                window.close_dialog(cx);
                            }
                            cx.notify();
                        });
                    });
            dialog.child(body.child(actions.child(cancel)))
        });
        self.run_protection(op, Mode::Check, window, cx);
    }

    fn run_protection(
        &mut self,
        op: Operation,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        self.protection = Some(Protection::Checking);
        let services = self.services.clone();
        let mut pending = self.candidate.take();
        cx.spawn_in(window, async move |this, cx| {
            let mut lease: Option<Drain> = None;
            loop {
                let services = services.clone();
                let flag = cancel.clone();
                let candidate = pending.take();
                let (next, result, returned) = cx
                    .background_spawn(async move {
                        let mut guard = services
                            .supervisor
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let mut candidate = candidate;
                        let Some(sup) = guard.as_mut() else {
                            return (
                                None,
                                if op == Operation::Quit {
                                    Ok(0)
                                } else {
                                    Err("网关监督不可用".to_string())
                                },
                                None,
                            );
                        };
                        let before = sup.status();
                        let mut replaced = false;
                        let outcome = (|| {
                            let before_stop = || {
                                if op == Operation::Change && !matches!(mode, Mode::Check) {
                                    candidate
                                        .as_ref()
                                        .ok_or("候选账号不可用")?
                                        .confirm_after_wait()?;
                                }
                                Ok::<(), String>(())
                            };
                            if matches!(mode, Mode::Force) {
                                before_stop()?;
                                let stopped = sup.stop(StopReason::UserRequested);
                                if !matches!(stopped.state, GatewayState::Stopped) {
                                    return Err(stopped.state.detail());
                                }
                            } else {
                                if lease.is_none() {
                                    lease = sup.begin_drain()?;
                                }
                                if let Some(drain) = lease.as_ref() {
                                    let n = sup.poll_drain(
                                        drain,
                                        matches!(mode, Mode::Check),
                                        &flag,
                                        before_stop,
                                    )?;
                                    if n > 0 {
                                        return Ok(n);
                                    }
                                } else {
                                    before_stop()?;
                                }
                            }
                            if op == Operation::Change {
                                let next = candidate
                                    .take()
                                    .and_then(|c| Arc::try_unwrap(c).ok())
                                    .ok_or("候选账号不可用")?;
                                let account = next.account().to_owned();
                                replaced = true;
                                let (saved, cleanup) = sup.install_candidate(next)?;
                                services.set_session_name(Some(account));
                                services.set_credentials(
                                    saved
                                        .map(LoadOutcome::Loaded)
                                        .unwrap_or(LoadOutcome::Missing),
                                );
                                cleanup?;
                            }
                            if op == Operation::SignOut {
                                sup.clear_login()?;
                                services.set_session_name(None);
                                services.set_credentials(LoadOutcome::Missing);
                            }
                            if matches!(op, Operation::Restart | Operation::SignOut) {
                                replaced = true;
                                let status = sup.start_or_attach();
                                if !matches!(status.state, GatewayState::Running { .. }) {
                                    return Err(status.state.detail());
                                }
                            }
                            Ok(0)
                        })();
                        let after = sup.status();
                        if replaced || after != before {
                            services.publish_gateway_status(after.clone());
                        }
                        (lease, outcome, candidate)
                    })
                    .await;
                lease = next;
                pending = returned;
                let again = cx
                    .update(|window, cx| {
                        this.update(cx, |page, cx| {
                            if op == Operation::Quit
                                && matches!(mode, Mode::Check)
                                && !matches!(result, Ok(0))
                            {
                                page.services.set_paused(false);
                                cx.activate(true);
                                crate::app::native_window_visibility(window, true);
                                window.activate_window();
                            }
                            if op == Operation::Restart {
                                page.restart = match &result {
                                    Err(e) if e != "已取消维护" => {
                                        RestartState::Failed(e.clone())
                                    }
                                    _ => RestartState::Idle,
                                };
                            }
                            let mut again = false;
                            page.protection = match result {
                                Ok(0) => {
                                    window.close_dialog(cx);
                                    if op == Operation::Change {
                                        cx.emit(PageEvent::AccountChanged);
                                    }
                                    if op == Operation::SignOut {
                                        cx.emit(PageEvent::SignedOut);
                                    }
                                    if op == Operation::Quit {
                                        cx.quit();
                                    } else {
                                        page.refresh_now(cx);
                                    }
                                    None
                                }
                                Ok(n) if matches!(mode, Mode::Check) => {
                                    page.candidate = pending.take();
                                    Some(Protection::Choice(n))
                                }
                                Ok(n) => {
                                    again = true;
                                    Some(Protection::Waiting(n, cancel.clone()))
                                }
                                Err(ref e) if e == "已取消维护" => {
                                    window.close_dialog(cx);
                                    None
                                }
                                Err(e) => Some(Protection::Error(e)),
                            };
                            cx.notify();
                            again
                        })
                        .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
                cx.background_executor().timer(DRAIN_POLL_INTERVAL).await;
            }
        })
        .detach();
        cx.notify();
    }
}
