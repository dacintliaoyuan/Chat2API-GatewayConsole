//! 真实回环网关、内存中的专用浏览器和只接受测试令牌的模型目录。
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::Duration;
use um_desktop::account::{self, Credentials};
use um_gateway::{
    config::{GatewayConfig, Role},
    login::HttpCredentialProbe,
    GatewayServer, ServerHandle,
};

#[path = "login_fixture.rs"]
mod fixture;
use fixture::*;

struct Upstream {
    addr: std::net::SocketAddr,
    worker: Option<std::thread::JoinHandle<()>>,
    checks: Arc<AtomicUsize>,
}
impl Upstream {
    fn start() -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let checks = Arc::new(AtomicUsize::new(0));
        let seen = checks.clone();
        let worker = std::thread::spawn(move || {
            for socket in socket.incoming() {
                let mut conn = socket.unwrap();
                let mut reader = BufReader::new(&conn);
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or_default() == 0 {
                    break;
                }
                let models = line.starts_with("GET /api/models ");
                let mut valid = false;
                for line in reader.lines().map_while(Result::ok) {
                    if line.is_empty() {
                        break;
                    }
                    valid |= line.eq_ignore_ascii_case(&format!("Authorization: Bearer {TOKEN}"));
                }
                let status = if models && valid {
                    seen.fetch_add(1, SeqCst);
                    "200 OK"
                } else {
                    "401 Unauthorized"
                };
                let body = r#"{"data":[]}"#;
                let _=write!(conn,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            }
        });
        Self {
            addr,
            worker: Some(worker),
            checks,
        }
    }
    fn gateway(&self, svc: &Services, edge: Arc<Edge>, timeout: Duration) -> ServerHandle {
        self.gateway_with_limit(
            svc,
            edge,
            timeout,
            GatewayConfig::default().reauth_max_attempts_per_window,
        )
    }

    fn gateway_with_limit(
        &self,
        svc: &Services,
        edge: Arc<Edge>,
        timeout: Duration,
        attempts: usize,
    ) -> ServerHandle {
        let p = &svc.paths;
        p.ensure_dirs().unwrap();
        um_desktop::gateway::ensure_control_token(&p.control_token).unwrap();
        let config = GatewayConfig {
            role: Role::Local,
            desktop_instance: true,
            candidate: true,
            upstream_base_url: format!("http://{}", self.addr),
            control_token_file: Some(p.control_token.clone()),
            token_file: Some(p.token.clone()),
            profile_dir: Some(p.profile_dir.clone()),
            login_display_file: Some(p.instance_dir.join("display")),
            login_history_file: Some(p.login_history.clone()),
            auth_state_file: Some(p.auth_state.clone()),
            service_log: Some(p.service_log.clone()),
            usage_log: Some(p.usage_log.clone()),
            upstream_fault_log: Some(p.upstream_faults.clone()),
            reauth_max_attempts_per_window: attempts,
            login_timeout: timeout,
            login_idle_timeout: timeout,
            login_stage_settle_timeout: Duration::ZERO,
            login_poll_interval: Duration::from_millis(4),
            login_click_observe_timeout: Duration::from_millis(8),
            auth_watch_interval: Some(Duration::from_secs(300)),
            ..Default::default()
        };
        let probe = HttpCredentialProbe::from_config(&config).unwrap();
        let server =
            GatewayServer::start_with_login(config, Arc::new(Factory(edge)), Arc::new(probe))
                .unwrap();
        svc.set_port(server.addr().port());
        {
            let mut status = svc.gateway.lock().unwrap();
            status.state = um_desktop::gateway::GatewayState::Running {
                ownership: um_desktop::gateway::Ownership::Managed,
            };
            status.port = server.addr().port();
            status.base_url = svc.base_url();
        }
        um_desktop::gateway::bump_status_revision(&svc.base_url());
        server
    }
}
impl Drop for Upstream {
    fn drop(&mut self) {
        drop(TcpStream::connect(self.addr));
        self.worker.take().unwrap().join().unwrap();
    }
}
fn until(window: &mut VisualTestContext, done: impl Fn(&mut Window) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        window.cx.run_until_parked();
        if window.update(|w, cx| {
            w.render_frame(cx);
            done(w)
        }) {
            return;
        }
        if std::time::Instant::now() >= end {
            let state = window.update(|w, _| {
                ["login-progress", "login-error", "login-result"]
                    .map(|id| w.try_find(id).and_then(|e| e.label().map(str::to_string)))
            });
            panic!("等待窗口变化超时 {state:?}");
        }
        window
            .cx
            .executor()
            .advance_clock(Duration::from_millis(300));
    }
}
#[gpui_kit::test]
fn skip_intro_while_gateway_starts_keeps_account_entry_available(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("skip-before-health");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut config = svc.config_snapshot();
    config.intro_dismissed = false;
    svc.store_config(&config);
    svc.gateway.lock().unwrap().state = GatewayState::Starting;
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("login-skip").visible());
        w.click("login-skip", cx);
        w.render_frame(cx);
        assert!(w.try_find("login-dialog").is_none());
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.find("login-dialog").visible());
        assert!(w.try_find("login-skip").is_none());
    });
}

#[gpui_kit::test]
fn failed_private_poll_is_not_replaced_by_public_overview_auth(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("poll-authority");
    let svc = services(&dir, LoadOutcome::Missing);
    let upstream = Upstream::start();
    svc.paths.ensure_dirs().unwrap();
    let token = serde_json::json!({
        "url": format!("http://{}", upstream.addr), "token": TOKEN,
        "saved_at": "2026-12-10T12:00:00+08:00",
    });
    std::fs::write(&svc.paths.token, token.to_string()).unwrap();
    let _server = upstream.gateway(&svc, Arc::new(Edge::default()), Duration::from_secs(20));
    let (mut window, app, _) = open_window(cx, svc.clone(), size(px(1060.), px(720.)));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("sidebar-account").label(), Some("UM 账号，已登录"));
    });
    // The isolated gateway keeps its own control token. The public health
    // response remains valid but the next authenticated read must fail.
    std::fs::write(&svc.paths.control_token, "9".repeat(64)).unwrap();
    window.cx.executor().advance_clock(Duration::from_secs(5));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("sidebar-account").label(), Some("UM 账号，状态未知"));
        app.update(cx, |app, cx| app.refresh_overview_at(1_796_875_200_000, cx));
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        let auth = w.find("overview-status-auth-value");
        assert!(auth.label().is_some_and(|s| s.contains("已登录")));
        assert_eq!(w.find("sidebar-account").label(), Some("UM 账号，状态未知"));
    });
}

#[gpui_kit::test]
fn skipping_intro_keeps_the_initial_auth_answer_without_waiting_for_another_poll(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("account-skip-intro");
    let svc = services(&dir, LoadOutcome::Missing);
    let mut config = svc.config_snapshot();
    config.intro_dismissed = false;
    svc.store_config(&config);
    svc.paths.ensure_dirs().unwrap();
    let upstream = Upstream::start();
    let _server = upstream.gateway(&svc, Arc::new(Edge::default()), Duration::from_secs(20));
    let (mut window, _, _) = open_window(cx, svc.clone(), size(px(1060.), px(720.)));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("login-skip").visible());
        w.click("login-skip", cx);
        w.render_frame(cx);
        assert!(svc.config_snapshot().intro_dismissed);
        assert!(w.try_find("login-dialog").is_none());
        assert_eq!(w.find("sidebar-account").label(), Some("登录 UM 账号"));
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.find("login-dialog").visible());
        assert!(w.try_find("login-skip").is_none());
    });
}

#[gpui_kit::test]
fn startup_account_uses_the_first_confirmed_overview_without_waiting_for_poll(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("account-initial-health");
    let svc = services(&dir, LoadOutcome::Missing);
    let upstream = Upstream::start();
    svc.paths.ensure_dirs().unwrap();
    let token = serde_json::json!({
        "url": format!("http://{}", upstream.addr), "token": TOKEN,
        "saved_at": "2026-12-10T12:00:00+08:00",
    });
    std::fs::write(&svc.paths.token, token.to_string()).unwrap();
    let _server = upstream.gateway(&svc, Arc::new(Edge::default()), Duration::from_secs(20));
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        let auth = w.find("overview-status-auth-value");
        assert!(
            auth.label().is_some_and(|s| s.contains("已登录")),
            "{:?}",
            auth.label()
        );
        assert_eq!(w.find("sidebar-account").label(), Some("UM 账号，已登录"));
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.find("account-menu").visible());
        assert!(w.try_find("login-account").is_none());
    });
}

fn submit(window: &mut VisualTestContext, remember: bool) {
    // Wait for the first local status before using the signed-out action.
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("nav-help", cx);
        w.click("sidebar-account", cx);
        w.click("login-account", cx);
        w.input(ACCOUNT, cx);
        w.press("tab", cx);
        w.input(PASSWORD, cx);
        if remember {
            w.press("enter", cx);
        } else {
            w.click("login-remember", cx);
            w.click("login-submit", cx);
        }
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("login-progress").visible());
    });
}

#[gpui_kit::test]
fn auth_card_login_dialog_explains_an_unusable_local_record_until_edit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-unusable");
    let path = account::credentials_path(&InstancePaths::under(dir.path()).app_data);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"{TEST-PRIVATE-PATH").unwrap();
    let saved = account::load_from(&path);
    assert!(matches!(saved, LoadOutcome::Unusable(_)));
    let svc = services(&dir, saved);
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("nav-help", cx);
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.try_find("login-error").is_some(), "缺少本机凭据提示");
        let hint = w.find("login-error").label().unwrap().to_owned();
        assert!(hint.contains("保存的登录信息不可用"));
        assert!(!hint.contains("TEST-"));
        w.click("login-account", cx);
        w.input(ACCOUNT, cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("login-error").is_none());
    });
}

#[gpui_kit::test]
fn account_dialog_waits_for_verified_session_before_saving(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-real");
    let upstream = Upstream::start();
    let edge = Arc::new(Edge::default());
    let svc = services(&dir, LoadOutcome::Missing);
    let _server = upstream.gateway(&svc, edge.clone(), Duration::from_secs(20));
    let (mut window, app, _) = open_window(cx, svc.clone(), size(px(1060.), px(720.)));
    submit(&mut window, true);
    until(&mut window, |w| {
        w.find("login-progress").label().unwrap().contains("Duo")
    });
    let path = account::credentials_path(dir.path());
    assert!(!path.exists());
    assert_eq!(upstream.checks.load(SeqCst), 0);
    assert!(edge.submitted.load(SeqCst));
    assert_eq!(edge.headful.load(SeqCst), edge.minimized.load(SeqCst));
    if cfg!(windows) {
        assert!(edge.minimized.load(SeqCst));
    }
    edge.allow_session.store(true, SeqCst);
    until(&mut window, |w| w.try_find("login-dialog").is_none());
    assert!(upstream.checks.load(SeqCst) > 0);
    assert_eq!(
        account::load_from(&path),
        LoadOutcome::Loaded(Credentials {
            account: ACCOUNT.into(),
            password: PASSWORD.into()
        })
    );
    window.update(|w, cx| {
        assert_eq!(app.read(cx).page(), Page::Overview);
        assert_eq!(w.find("sidebar-account").label(), Some("student，已登录"));
        assert!(w.find("login-result").label().unwrap().contains("已保存"));
    });
    for p in [
        &svc.paths.service_log,
        &svc.paths.login_history,
        &svc.paths.auth_state,
    ] {
        let text = std::fs::read_to_string(p).unwrap_or_default();
        assert!(!text.contains(PASSWORD) && !text.contains(TOKEN));
    }
}

#[gpui_kit::test]
fn unremembered_login_and_browser_do_not_persist_a_password(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for browser in [false, true] {
        let dir = TempDir::new("login-private");
        let upstream = Upstream::start();
        let edge = Arc::new(Edge::default());
        let svc = services(&dir, LoadOutcome::Missing);
        // The fake browser does not need a real display. Use an isolated
        // descriptor as in the gateway login tests on headless Linux.
        #[cfg(unix)]
        if browser {
            let p = &svc.paths;
            p.ensure_dirs().unwrap();
            let auth = p.instance_dir.join("fixture-xauthority");
            let socket = p.instance_dir.join("fixture-socket");
            std::fs::write(&auth, b"").unwrap();
            std::fs::write(&socket, b"").unwrap();
            std::fs::write(
                p.instance_dir.join("display"),
                format!(
                    "UM_LOGIN_DISPLAY=:99\nUM_LOGIN_XAUTHORITY={}\nUM_LOGIN_DISPLAY_SOCKET={}\n",
                    auth.display(),
                    socket.display()
                ),
            )
            .unwrap();
        }
        let _server = upstream.gateway(&svc, edge.clone(), Duration::from_secs(20));
        let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
        if browser {
            window.cx.run_until_parked();
            window.update(|w, cx| {
                w.render_frame(cx);
                w.click("sidebar-account", cx);
                w.click("login-browser", cx);
            });
        } else {
            submit(&mut window, false);
        }
        edge.allow_session.store(true, SeqCst);
        until(&mut window, |w| w.try_find("login-dialog").is_none());
        assert_eq!(
            edge.headful.load(SeqCst) && !edge.minimized.load(SeqCst),
            browser
        );
        if cfg!(windows) {
            assert_eq!(edge.minimized.load(SeqCst), !browser);
        }
        assert!(upstream.checks.load(SeqCst) > 0);
        assert!(!account::credentials_path(dir.path()).exists());
        if !browser {
            window.update(|w, cx| {
                assert_eq!(w.find("sidebar-account-name").label(), Some(ACCOUNT));
                w.click("sidebar-account", cx);
                w.render_frame(cx);
                assert_eq!(w.find("account-menu-name").label(), Some(ACCOUNT));
            });
            let preferences =
                std::fs::read_to_string(dir.path().join("desktop.json")).unwrap_or_default();
            assert!(!preferences.contains(ACCOUNT) && !preferences.contains(PASSWORD));
        }
    }
}

#[gpui_kit::test]
fn reopening_a_saved_form_observes_the_current_shared_login_limit(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-resume-limit");
    let svc = services(&dir, LoadOutcome::Missing);
    let (mut window, app, _) = open_window(cx, svc.clone(), size(px(1060.), px(720.)));
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.click("login-close", cx);
        let blocked = account::AuthStatus::parse(&serde_json::json!({
            "state":"needs_login", "error":"reauth_refused:global_attempt_cap",
            "recovery":{"next_attempt_epoch":chrono::Local::now().timestamp()+180}
        }))
        .unwrap();
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&blocked, false, cx);
        });
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.find("login-error").label().unwrap().contains("共用次数"));
        for id in ["login-submit", "login-browser"] {
            assert_eq!(w.find(id).disabled(), Some(true), "{id}");
        }
        w.click("login-close", cx);
        let released =
            account::AuthStatus::parse(&serde_json::json!({"state":"needs_login"})).unwrap();
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&released, false, cx);
        });
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.try_find("login-error").is_none());
        for id in ["login-submit", "login-browser"] {
            assert_ne!(w.find(id).disabled(), Some(true), "{id}");
        }
        w.click("login-close", cx);
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&blocked, false, cx);
        });
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert_eq!(w.find("login-browser").disabled(), Some(true));
        w.click("login-close", cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        svc.set_port(listener.local_addr().unwrap().port());
        let ready =
            account::AuthStatus::parse(&serde_json::json!({"state":"needs_login"})).unwrap();
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&ready, false, cx);
        });
        w.render_frame(cx);
        w.click("sidebar-account", cx);
        w.render_frame(cx);
        assert!(w.try_find("login-error").is_none());
        for id in ["login-submit", "login-browser"] {
            assert_ne!(w.find(id).disabled(), Some(true), "{id}");
        }
    });
}

#[gpui_kit::test]
fn both_login_entries_explain_the_shared_limit_before_any_more_launches(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for browser in [true, false] {
        let dir = TempDir::new("login-rate-limit");
        let upstream = Upstream::start();
        let edge = Arc::new(Edge::default());
        let svc = services(&dir, LoadOutcome::Missing);
        let _server = upstream.gateway_with_limit(&svc, edge.clone(), Duration::from_secs(20), 1);
        let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
        submit(&mut window, true);
        until(&mut window, |w| {
            w.find("login-progress").label().unwrap().contains("Duo")
        });
        window.update(|w, cx| w.click("login-cancel", cx));
        until(&mut window, |w| w.try_find("login-error").is_some());
        if browser {
            window.update(|w, cx| w.click("login-browser", cx));
        } else {
            window.update(|w, cx| {
                w.click("login-account", cx);
                w.input(ACCOUNT, cx);
                w.press("tab", cx);
                w.input(PASSWORD, cx);
                w.click("login-submit", cx);
            });
        }
        until(&mut window, |w| w.try_find("login-error").is_some());
        window.update(|w, _| {
            let hint = w.find("login-error");
            let message = hint.label().unwrap();
            assert!(
                message.contains("次数")
                    && message.contains("浏览器")
                    && message.contains("再试")
                    && message.contains(':'),
                "{message}"
            );
            assert!(!message.contains("Duo"));
        });
        assert_eq!(edge.launches.load(SeqCst), 1);
        assert!(!account::credentials_path(dir.path()).exists());
    }
}

#[gpui_kit::test]
fn cancelled_duo_does_not_save_login(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-cancel");
    let upstream = Upstream::start();
    let edge = Arc::new(Edge::default());
    let svc = services(&dir, LoadOutcome::Missing);
    let _server = upstream.gateway(&svc, edge.clone(), Duration::from_secs(20));
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    submit(&mut window, true);
    until(&mut window, |w| {
        w.find("login-progress").label().unwrap().contains("Duo")
    });
    window.update(|w, cx| w.click("login-cancel", cx));
    until(&mut window, |w| w.try_find("login-error").is_some());
    window.update(|w, cx| {
        w.click("login-submit", cx);
        assert!(
            w.try_find("login-account-error").is_some(),
            "取消后应清除这次登录的临时输入"
        );
        w.click("login-account", cx);
        w.input("again", cx);
        w.click("login-submit", cx);
        assert!(w.try_find("login-password-error").is_some());
    });
    assert!(!account::credentials_path(dir.path()).exists());
    assert_eq!(edge.launches.load(SeqCst), 1);
}

#[gpui_kit::test]
fn signed_out_gateway_rejects_inference_until_verified_login(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-after-signout");
    let upstream = Upstream::start();
    let edge = Arc::new(Edge::default());
    let svc = services(&dir, LoadOutcome::Missing);
    svc.paths.ensure_dirs().unwrap();
    let marker = svc.paths.instance_dir.join("signed-out");
    std::fs::write(&marker, b"1").unwrap();
    let _server = upstream.gateway(&svc, edge.clone(), Duration::from_secs(20));
    let response = ureq::post(&format!("{}/v1/chat/completions", svc.base_url())).send_json(
        serde_json::json!({"model":"fixture","messages":[{"role":"user","content":"test"}]}),
    );
    assert!(matches!(response, Err(ureq::Error::Status(401, _))));
    assert_eq!(edge.launches.load(SeqCst), 0);
    assert!(marker.exists());
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    submit(&mut window, false);
    edge.allow_session.store(true, SeqCst);
    until(&mut window, |w| w.try_find("login-dialog").is_none());
    assert!(!marker.exists());
    assert!(upstream.checks.load(SeqCst) > 0);
}

#[gpui_kit::test]
fn later_round_success_never_saves_the_previous_form(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-replaced-round");
    let svc = services(&dir, LoadOutcome::Missing);
    svc.paths.ensure_dirs().unwrap();
    let control = um_desktop::gateway::ensure_control_token(&svc.paths.control_token).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    svc.publish_gateway_status(um_desktop::gateway::GatewayStatus {
        state: um_desktop::gateway::GatewayState::Running {
            ownership: um_desktop::gateway::Ownership::Managed,
        },
        port: address.port(),
        base_url: svc.paths.base_url(address.port()),
        supervision_log: svc.paths.supervision_log.clone(),
    });
    let server = std::thread::spawn(move || {
        let mut submitted = false;
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            use um_gateway::desktop_identity::{answer, CHALLENGE_HEADER, PROOF_HEADER};
            let mut length = 0;
            let mut proof = None;
            let mut authorized = false;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header.trim().is_empty() {
                    break;
                }
                let (key, value) = header.split_once(':').unwrap();
                if key.eq_ignore_ascii_case("Content-Length") {
                    length = value.trim().parse().unwrap();
                } else if key.eq_ignore_ascii_case(CHALLENGE_HEADER) {
                    proof = answer(control.expose(), value.trim());
                } else if key.eq_ignore_ascii_case("X-Admin-Control") {
                    authorized = value.trim() == control.expose();
                }
            }
            if line.starts_with("GET /health ") {
                assert!(!authorized);
                let proof =
                    proof.map_or_else(String::new, |value| format!("{PROOF_HEADER}: {value}\r\n"));
                let body = r#"{"chat2api_version":"test","status":"ok"}"#;
                write!(socket, "HTTP/1.1 200 OK\r\n{proof}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                continue;
            }
            std::io::Read::read_exact(&mut reader, &mut vec![0; length]).unwrap();
            let body = if line.starts_with("POST /admin/auth/login ") {
                assert!(authorized);
                submitted = true;
                r#"{"state":"logging_in","recovery":{"round":7}}"#
            } else if submitted && line.starts_with("GET /admin/auth/status ") {
                r#"{"state":"valid","recovery":{"round":8}}"#
            } else {
                r#"{"state":"needs_login"}"#
            };
            let _=write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
        }
    });
    let (mut window, _, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    submit(&mut window, true);
    until(&mut window, |w| {
        w.try_find("login-error").is_some() || w.try_find("login-result").is_some()
    });
    drop(TcpStream::connect(address));
    server.join().unwrap();
    assert!(!account::credentials_path(dir.path()).exists());
    window.update(|w, _| assert!(w.find("login-error").label().unwrap().contains("轮次")));
}

#[gpui_kit::test]
fn banner_recovery_saves_the_verified_update_and_returns_to_the_original_page(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-recovery-page");
    let upstream = Upstream::start();
    let edge = Arc::new(Edge::default());
    let svc = services(&dir, LoadOutcome::Missing);
    let _server = upstream.gateway(&svc, edge.clone(), Duration::from_secs(20));
    let (mut window, app, _) = open_window(cx, svc, size(px(1060.), px(720.)));
    window.update(|w, cx| {
        w.render_frame(cx);
        w.click("nav-help", cx);
        let rejected = account::AuthStatus::parse(&serde_json::json!({
            "state":"failed", "error":"upstream_credential_rejected"
        }))
        .unwrap();
        app.update(cx, |app, cx| {
            app.handle_auth_notification(&rejected, false, cx);
        });
        w.render_frame(cx);
        assert!(w.find("login-banner").label().unwrap().contains("密码"));
        w.click("login-banner-continue", cx);
        w.render_frame(cx);
        w.click("login-account", cx);
        w.input(ACCOUNT, cx);
        w.press("tab", cx);
        w.input(PASSWORD, cx);
        w.press("enter", cx);
    });
    until(&mut window, |w| {
        w.find("login-progress").label().unwrap().contains("Duo")
    });
    let before_recovery = window.update(|_, cx| app.read(cx).services().refresh_epoch());
    edge.allow_session.store(true, SeqCst);
    until(&mut window, |w| w.try_find("login-dialog").is_none());
    window.update(|w, cx| {
        assert!(w.try_find("login-banner").is_none());
        assert!(
            app.read(cx).services().refresh_epoch() > before_recovery,
            "原地恢复后，先前的总览读取必须失效"
        );
        assert!(w.find("login-result").label().unwrap().contains("已保存"));
        assert_eq!(app.read(cx).page(), Page::Help);
    });
}

#[gpui_kit::test]
fn recent_login_opens_the_exact_run_and_never_substitutes_a_reused_number(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("login-evidence");
    let upstream = Upstream::start();
    let svc = services(&dir, LoadOutcome::Missing);
    {
        let mut config = svc.config.lock().unwrap();
        config.settings.auto_refresh = um_desktop::config::AutoRefresh::Off;
        config.retention.login_round_days = None;
    }
    let _server = upstream.gateway(&svc, Arc::new(Edge::default()), Duration::from_secs(20));
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-10T12:00:00+08:00")
        .unwrap()
        .timestamp();
    let record = |run: &str, age: i64, result: &str| {
        serde_json::json!({
            "run_id": run, "round": 7, "state": "completed", "outcome": result,
            "started_epoch": now - age, "ended_epoch": now - age + 1
        })
    };
    // 同一轮号在重启后可复用。最新的一轮成功，不是总览里的失败证据。
    let newer = record("other-run", 2, "restored");
    let target = record("issue-run", 6, "rejected");
    std::fs::write(&svc.paths.login_history, format!("{target}\n{newer}\n")).unwrap();
    let (mut window, app, _) = open_window(cx, svc.clone(), size(px(1060.), px(2000.)));
    window.cx.run_until_parked();
    window.update(|_, cx| app.update(cx, |app, cx| app.refresh_overview_at(now * 1000, cx)));
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("overview-issue-login").is_some());
        w.click("overview-issue-login", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(app.read(cx).page(), Page::Logs);
        assert!(w.try_find("logs-rounds-detail-issue-run:7").is_some());
        assert!(w.try_find("logs-rounds-row-other-run:7").is_none());
        w.click("evidence-back", cx);
    });
    window.cx.run_until_parked();
    std::fs::write(&svc.paths.login_history, format!("{newer}\n")).unwrap();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(app.read(cx).page(), Page::Overview);
        w.click("overview-issue-login", cx);
    });
    window.cx.run_until_parked();
    window.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("logs-rounds-empty").is_some());
        assert!(w.try_find("logs-rounds-row-other-run:7").is_none());
        assert!(w.try_find("logs-rounds-detail-issue-run:7").is_none());
    });
}
