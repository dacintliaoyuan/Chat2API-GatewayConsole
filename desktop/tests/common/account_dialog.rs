//! 真实回环网关、内存中的专用浏览器和只接受测试令牌的模型目录。
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;
use um_desktop::account::{self, Credentials};
use um_gateway::{
    config::{GatewayConfig, Role},
    login::{
        BrowserUnavailable, ControlObservation, CredentialField, HttpCredentialProbe,
        LaunchRequest, LoginBrowser, LoginBrowserFactory, LoginFailure, LoginPage, VisibleTarget,
    },
    GatewayServer, ServerHandle,
};

const ACCOUNT: &str = "student";
const PASSWORD: &str = "fixture-secret";
const TOKEN: &str = "fixture-session";
#[derive(Default)]
struct Edge {
    launches: AtomicUsize,
    headful: AtomicBool,
    submitted: AtomicBool,
    allow_session: AtomicBool,
}
struct Form {
    edge: Arc<Edge>,
    account: AtomicBool,
    password: AtomicBool,
}
struct Factory(Arc<Edge>);
impl LoginBrowserFactory for Factory {
    fn resolve_browser(&self) -> Result<PathBuf, BrowserUnavailable> {
        Ok("fixture-edge".into())
    }
    fn launch(&self, r: &LaunchRequest) -> Result<Box<dyn LoginBrowser>, LoginFailure> {
        self.0.launches.fetch_add(1, SeqCst);
        self.0.headful.store(r.headful, SeqCst);
        Ok(Box::new(Form {
            edge: self.0.clone(),
            account: false.into(),
            password: false.into(),
        }))
    }
    fn cleanup_profile(&self, _: &Path) {}
}
impl LoginBrowser for Form {
    fn page(&self) -> &dyn LoginPage {
        self
    }
    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
}
impl LoginPage for Form {
    fn url(&self) -> String {
        if self.edge.submitted.load(SeqCst) {
            "https://api.duosecurity.com/".into()
        } else {
            "https://websso.um.edu.mo/adfs/ls/".into()
        }
    }
    fn is_closed(&self) -> bool {
        false
    }
    fn read_token(&self) -> Option<String> {
        (self.edge.allow_session.load(SeqCst)
            && (self.edge.submitted.load(SeqCst) || self.edge.headful.load(SeqCst)))
        .then(|| TOKEN.into())
    }
    fn drop_token(&self) -> Result<(), String> {
        Ok(())
    }
    fn reload(&self) -> Result<(), String> {
        Ok(())
    }
    fn wait(&self, d: Duration) -> Result<(), String> {
        std::thread::sleep(d.min(Duration::from_millis(4)));
        Ok(())
    }
    fn bring_to_front(&self) -> Result<(), String> {
        Ok(())
    }
    fn goto(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn any_visible(&self, _: &[&str]) -> bool {
        false
    }
    fn any_visible_text(&self, _: &[&str]) -> bool {
        false
    }
    fn credential_field(&self, s: &[&str]) -> CredentialField {
        let field = if s.contains(&"input[name=\"UserName\"]") {
            &self.account
        } else {
            &self.password
        };
        if field.load(SeqCst) {
            CredentialField::Filled
        } else {
            CredentialField::Empty
        }
    }
    fn credential_value(&self, _: &[&str]) -> Result<Option<String>, String> {
        Ok(self.account.load(SeqCst).then(|| ACCOUNT.into()))
    }
    fn observe_controls(&self, s: &[&str]) -> Option<ControlObservation> {
        s.contains(&"input[type=\"submit\"]")
            .then(|| ControlObservation {
                matched: 1,
                visible: 1,
                target: Some(VisibleTarget {
                    selector: s[0].into(),
                    index: 0,
                }),
            })
    }
    fn click(&self, _: &VisibleTarget) -> Result<(), String> {
        self.edge.submitted.store(
            self.account.load(SeqCst) && self.password.load(SeqCst),
            SeqCst,
        );
        Ok(())
    }
    fn fill(&self, s: &[&str], value: &str) -> Result<(), String> {
        if s.contains(&"input[name=\"UserName\"]") {
            self.account.store(value == ACCOUNT, SeqCst)
        } else {
            self.password.store(value == PASSWORD, SeqCst)
        }
        Ok(())
    }
    fn duo_requires_confirmation(&self) -> bool {
        true
    }
}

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
fn submit(window: &mut VisualTestContext, remember: bool) {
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
    assert!(!edge.headful.load(SeqCst));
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
        assert_eq!(edge.headful.load(SeqCst), browser);
        assert!(upstream.checks.load(SeqCst) > 0);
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
