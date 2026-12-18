use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;
use um_desktop::account::{
    sync_verified_login_credentials, AuthAdmin as _, Credentials, HttpAuthAdmin,
    LoginCredentialAdmin as _, LoginCredentialLease, LoginCredentialSyncError,
};
use um_desktop::gateway::ControlToken;
use um_gateway::{
    config::{GatewayConfig, Role},
    login::{
        BrowserUnavailable, ControlObservation, CredentialField, CredentialProbe,
        CredentialVerdict, LaunchRequest, LoginBrowser, LoginBrowserFactory, LoginFailure,
        LoginPage, VisibleTarget,
    },
    GatewayServer, ServerHandle,
};

const CONTROL: &str = "abababababababababababababababababababababababababababababababab";
const SSO_URL: &str = "https://websso.um.edu.mo/adfs/ls/";

struct PageState {
    closed: AtomicBool,
    token: Mutex<Option<String>>,
    next_token: Mutex<Option<String>>,
    account_filled: AtomicBool,
    password_filled: AtomicBool,
    account_value: Mutex<Option<String>>,
    fills: Mutex<Vec<String>>,
    submit_clicks: AtomicUsize,
}

#[derive(Clone)]
struct FixturePage(Arc<PageState>);

impl FixturePage {
    fn new() -> Self {
        Self(Arc::new(PageState {
            closed: AtomicBool::new(false),
            token: Mutex::new(None),
            next_token: Mutex::new(None),
            account_filled: AtomicBool::new(false),
            password_filled: AtomicBool::new(false),
            account_value: Mutex::new(None),
            fills: Mutex::new(Vec::new()),
            submit_clicks: AtomicUsize::new(0),
        }))
    }

    fn reset(&self, token: &str) {
        self.0.closed.store(false, SeqCst);
        *self.0.token.lock().unwrap() = None;
        *self.0.next_token.lock().unwrap() = Some(token.to_string());
        self.0.account_filled.store(false, SeqCst);
        self.0.password_filled.store(false, SeqCst);
        *self.0.account_value.lock().unwrap() = None;
        self.0.fills.lock().unwrap().clear();
        self.0.submit_clicks.store(0, SeqCst);
    }

    fn pending(&self) {
        self.0.closed.store(false, SeqCst);
        *self.0.token.lock().unwrap() = None;
        *self.0.next_token.lock().unwrap() = None;
        self.0.account_filled.store(false, SeqCst);
        self.0.password_filled.store(false, SeqCst);
        *self.0.account_value.lock().unwrap() = None;
        self.0.fills.lock().unwrap().clear();
        self.0.submit_clicks.store(0, SeqCst);
    }

    fn fills(&self) -> Vec<String> {
        self.0.fills.lock().unwrap().clone()
    }
}

impl LoginPage for FixturePage {
    fn url(&self) -> String {
        if self.0.token.lock().unwrap().is_some() {
            "https://api.duosecurity.com/".to_string()
        } else {
            SSO_URL.to_string()
        }
    }

    fn is_closed(&self) -> bool {
        self.0.closed.load(SeqCst)
    }

    fn read_token(&self) -> Option<String> {
        self.0.token.lock().unwrap().clone()
    }

    fn drop_token(&self) -> Result<(), String> {
        *self.0.token.lock().unwrap() = None;
        Ok(())
    }

    fn reload(&self) -> Result<(), String> {
        Ok(())
    }

    fn wait(&self, duration: Duration) -> Result<(), String> {
        thread::sleep(duration.min(Duration::from_millis(4)));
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

    fn credential_field(&self, selectors: &[&str]) -> CredentialField {
        if selectors.contains(&"input[name=\"UserName\"]") {
            if self.0.account_filled.load(SeqCst) {
                CredentialField::Filled
            } else {
                CredentialField::Empty
            }
        } else if self.0.password_filled.load(SeqCst) {
            CredentialField::Filled
        } else {
            CredentialField::Empty
        }
    }

    fn credential_value(&self, selectors: &[&str]) -> Result<Option<String>, String> {
        if selectors.contains(&"input[name=\"UserName\"]") {
            Ok(self.0.account_value.lock().unwrap().clone())
        } else {
            Ok(None)
        }
    }

    fn observe_controls(&self, selectors: &[&str]) -> Option<ControlObservation> {
        selectors
            .contains(&"input[type=\"submit\"]")
            .then(|| ControlObservation {
                matched: 1,
                visible: 1,
                target: Some(VisibleTarget {
                    selector: selectors[0].to_string(),
                    index: 0,
                }),
            })
    }

    fn click(&self, _: &VisibleTarget) -> Result<(), String> {
        self.0.submit_clicks.fetch_add(1, SeqCst);
        if self.0.account_filled.load(SeqCst) && self.0.password_filled.load(SeqCst) {
            *self.0.token.lock().unwrap() = self.0.next_token.lock().unwrap().clone();
        }
        Ok(())
    }

    fn fill(&self, selectors: &[&str], value: &str) -> Result<(), String> {
        self.0.fills.lock().unwrap().push(value.to_string());
        if selectors.contains(&"input[name=\"UserName\"]") {
            *self.0.account_value.lock().unwrap() = Some(value.to_string());
            self.0.account_filled.store(true, SeqCst);
        } else {
            self.0.password_filled.store(true, SeqCst);
        }
        Ok(())
    }
}

struct Browser {
    page: FixturePage,
}

impl LoginBrowser for Browser {
    fn page(&self) -> &dyn LoginPage {
        &self.page
    }

    fn close(&mut self) -> Result<(), String> {
        self.page.0.closed.store(true, SeqCst);
        Ok(())
    }
}

struct Factory(FixturePage);

impl LoginBrowserFactory for Factory {
    fn resolve_browser(&self) -> Result<PathBuf, BrowserUnavailable> {
        Ok("fixture-browser".into())
    }

    fn launch(&self, _: &LaunchRequest) -> Result<Box<dyn LoginBrowser>, LoginFailure> {
        Ok(Box::new(Browser {
            page: self.0.clone(),
        }))
    }

    fn cleanup_profile(&self, _: &Path) {}
}

struct ValidProbe;

impl CredentialProbe for ValidProbe {
    fn classify(&self, _: &str) -> CredentialVerdict {
        CredentialVerdict::valid(200)
    }
}

// Only the second, explicit browser round needs a display. The injected
// browser never opens it. Keep these markers inside this gateway's fixture
// so headless test runners exercise the same path without a global DISPLAY.
fn prepare_manual_login_display(temp: &TempDir) {
    let auth = temp.path().join("fixture-xauthority");
    let socket = temp.path().join("fixture-socket");
    std::fs::write(&auth, []).unwrap();
    std::fs::write(&socket, []).unwrap();
    std::fs::write(
        temp.path().join("display.env"),
        format!(
            "UM_LOGIN_DISPLAY=:99\nUM_LOGIN_XAUTHORITY={}\nUM_LOGIN_DISPLAY_SOCKET={}\n",
            auth.display(),
            socket.display()
        ),
    )
    .unwrap();
}

fn gateway(temp: &TempDir, page: FixturePage) -> (ServerHandle, HttpAuthAdmin, ControlToken) {
    gateway_at(temp, page, "http://127.0.0.1:9")
}

fn gateway_at(
    temp: &TempDir,
    page: FixturePage,
    upstream: &str,
) -> (ServerHandle, HttpAuthAdmin, ControlToken) {
    let control = ControlToken::parse(CONTROL).unwrap();
    let control_file = temp.path().join("control.token");
    std::fs::write(&control_file, control.expose()).unwrap();
    let mut config = GatewayConfig {
        role: Role::Local,
        desktop_instance: true,
        upstream_base_url: upstream.to_string(),
        upstream_token: "fixture-upstream".to_string(),
        control_token_file: Some(control_file),
        token_file: Some(temp.path().join("token.json")),
        profile_dir: Some(temp.path().join("profile")),
        login_display_file: Some(temp.path().join("display.env")),
        login_history_file: Some(temp.path().join("login-history.jsonl")),
        auth_state_file: Some(temp.path().join("auth-state.json")),
        login_timeout: Duration::from_secs(3),
        login_idle_timeout: Duration::from_secs(1),
        login_stage_settle_timeout: Duration::ZERO,
        login_poll_interval: Duration::from_millis(4),
        login_click_observe_timeout: Duration::from_millis(8),
        ..GatewayConfig::default()
    };
    config.candidate = true;
    let server =
        GatewayServer::start_with_login(config, Arc::new(Factory(page)), Arc::new(ValidProbe))
            .unwrap();
    (server, HttpAuthAdmin::new(), control)
}

// Saved credentials belong to an automatic round. An explicit visible
// round leaves the form to the user even when a password is available.
fn start_saved_round(base: &str, control: &ControlToken) {
    let response = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(3))
        .build()
        .post(&format!("{base}/admin/auth/login"))
        .set("X-Admin-Control", control.expose())
        .send_json(serde_json::json!({"visible":false}))
        .unwrap();
    assert_eq!(response.status(), 202);
}

fn wait_valid(
    admin: &HttpAuthAdmin,
    base: &str,
    control: &ControlToken,
) -> um_desktop::account::AuthStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = admin.read_status(base, control).unwrap();
        if status.state == um_desktop::account::AuthState::Valid {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "login did not verify: {status:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn remembered_credentials_apply_to_the_next_round_in_the_same_process() {
    let temp = TempDir::new().unwrap();
    let page = FixturePage::new();
    page.reset("first-token");
    let (server, admin, control) = gateway(&temp, page.clone());
    let base = format!("http://{}", server.addr());
    let first = Credentials {
        account: "fixture-first-account".to_string(),
        password: "fixture-first-password".to_string(),
    };
    admin.submit(&base, &control, Some(&first)).unwrap();
    let first_round = wait_valid(&admin, &base, &control).round.unwrap();
    assert_eq!(
        page.fills(),
        vec![
            "fixture-first-account".to_string(),
            "fixture-first-password".to_string()
        ]
    );

    let next = Credentials {
        account: "fixture-next-account".to_string(),
        password: "fixture-next-password".to_string(),
    };
    let path = temp.path().join("credentials.json");
    sync_verified_login_credentials(&admin, &base, &control, first_round, &path, Some(&next))
        .unwrap();

    page.reset("second-token");
    start_saved_round(&base, &control);
    let second_round = wait_valid(&admin, &base, &control).round.unwrap();
    assert!(second_round > first_round);
    assert_eq!(
        page.fills(),
        vec![
            "fixture-next-account".to_string(),
            "fixture-next-password".to_string()
        ]
    );
}

#[test]
fn clearing_remembered_credentials_stops_the_next_round_from_reusing_old_password() {
    let temp = TempDir::new().unwrap();
    let page = FixturePage::new();
    page.reset("first-token");
    let (server, admin, control) = gateway(&temp, page.clone());
    let base = format!("http://{}", server.addr());
    let first = Credentials {
        account: "fixture-old-account".to_string(),
        password: "fixture-old-password".to_string(),
    };
    admin.submit(&base, &control, Some(&first)).unwrap();
    let first_round = wait_valid(&admin, &base, &control).round.unwrap();

    let path = temp.path().join("credentials.json");
    sync_verified_login_credentials(&admin, &base, &control, first_round, &path, None).unwrap();
    page.reset("unused-token");
    start_saved_round(&base, &control);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = admin.read_status(&base, &control).unwrap();
        if status.manual_reason.as_deref() == Some("umpass_prefill_missing") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "clear did not take effect: {status:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(page.fills().is_empty());
}

#[test]
fn stale_round_is_rejected_before_the_local_file_changes() {
    let temp = TempDir::new().unwrap();
    let page = FixturePage::new();
    page.reset("first-token");
    let (server, admin, control) = gateway(&temp, page);
    let base = format!("http://{}", server.addr());
    let first = Credentials {
        account: "fixture-first-account".to_string(),
        password: "fixture-first-password".to_string(),
    };
    admin.submit(&base, &control, Some(&first)).unwrap();
    let first_round = wait_valid(&admin, &base, &control).round.unwrap();
    let path = temp.path().join("credentials.json");
    std::fs::write(&path, b"original-snapshot").unwrap();

    let error = sync_verified_login_credentials(
        &admin,
        &base,
        &control,
        first_round + 1,
        &path,
        Some(&Credentials {
            account: "fixture-wrong-round".to_string(),
            password: "fixture-wrong-round-password".to_string(),
        }),
    )
    .unwrap_err();
    assert!(matches!(error, LoginCredentialSyncError::StaleRound(_)));
    assert_eq!(std::fs::read(&path).unwrap(), b"original-snapshot");
}

#[test]
fn cancel_round_cannot_cancel_a_newer_round() {
    let temp = TempDir::new().unwrap();
    let page = FixturePage::new();
    page.reset("first-token");
    let (server, admin, control) = gateway(&temp, page.clone());
    let base = format!("http://{}", server.addr());
    let first = Credentials {
        account: "fixture-first-account".to_string(),
        password: "fixture-first-password".to_string(),
    };
    admin.submit(&base, &control, Some(&first)).unwrap();
    let first_round = wait_valid(&admin, &base, &control).round.unwrap();
    sync_verified_login_credentials(
        &admin,
        &base,
        &control,
        first_round,
        &temp.path().join("credentials.json"),
        Some(&first),
    )
    .unwrap();

    page.pending();
    prepare_manual_login_display(&temp);
    admin.submit(&base, &control, None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let second_round = loop {
        let status = admin.read_status(&base, &control).unwrap();
        if status.round.is_some_and(|round| round > first_round) {
            break status.round.unwrap();
        }
        assert!(
            Instant::now() < deadline,
            "second round did not start: {status:?}"
        );
        thread::sleep(Duration::from_millis(10));
    };

    let error = admin
        .cancel_round(&base, &control, first_round)
        .unwrap_err();
    assert!(
        error.contains("409") && error.contains("login_round_stale"),
        "{error}"
    );
    let status = admin.read_status(&base, &control).unwrap();
    assert_eq!(status.round, Some(second_round));
    assert_eq!(status.state, um_desktop::account::AuthState::LoggingIn);

    admin.cancel_round(&base, &control, second_round).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = admin.read_status(&base, &control).unwrap();
        if status.state == um_desktop::account::AuthState::Cancelled {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "exact round was not cancelled: {status:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn repeated_prepare_reuses_the_lease_and_invalid_commit_does_not_consume_it() {
    let temp = TempDir::new().unwrap();
    let page = FixturePage::new();
    page.reset("first-token");
    let (server, admin, control) = gateway(&temp, page);
    let base = format!("http://{}", server.addr());
    let first = Credentials {
        account: "fixture-first-account".to_string(),
        password: "fixture-first-password".to_string(),
    };
    admin.submit(&base, &control, Some(&first)).unwrap();
    let round = wait_valid(&admin, &base, &control).round.unwrap();

    let first_lease = admin
        .prepare_login_credentials(&base, &control, round, true)
        .unwrap();
    let second_lease = admin
        .prepare_login_credentials(&base, &control, round, true)
        .unwrap();
    assert_eq!(first_lease, second_lease);

    for wrong in [
        LoginCredentialLease {
            sync_token: "wrong-token".to_string(),
            ..first_lease.clone()
        },
        LoginCredentialLease {
            round: round + 1,
            ..first_lease.clone()
        },
    ] {
        assert!(admin
            .commit_login_credentials(&base, &control, &wrong, Some(&first))
            .is_err());
    }
    let committed = admin
        .commit_login_credentials(&base, &control, &first_lease, Some(&first))
        .unwrap();
    assert_eq!(committed.round, round);
    assert!(committed.remember);
}

#[test]
fn credential_sync_does_not_interrupt_an_in_flight_model_request() {
    let temp = TempDir::new().unwrap();
    let page = FixturePage::new();
    page.reset("first-token");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let upstream = thread::spawn(move || {
        while !worker_stop.load(SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let started_tx = started_tx.clone();
                    let stop = Arc::clone(&worker_stop);
                    thread::spawn(move || {
                        let mut reader = BufReader::new(&stream);
                        let mut request_line = String::new();
                        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut content_length = 0usize;
                        loop {
                            let mut header = String::new();
                            if reader.read_line(&mut header).unwrap_or(0) == 0
                                || header.trim().is_empty()
                            {
                                break;
                            }
                            if let Some(value) =
                                header.to_ascii_lowercase().strip_prefix("content-length:")
                            {
                                content_length = value.trim().parse().unwrap();
                            }
                        }
                        let mut body = vec![0; content_length];
                        let _ = reader.read_exact(&mut body);
                        let (status, payload) = if request_line.contains("/api/models") {
                            (
                                "200 OK",
                                r#"{"object":"list","data":[{"id":"fixture-model"}]}"#,
                            )
                        } else if request_line.contains("/api/chat/completions ") {
                            started_tx.send(request_line.clone()).ok();
                            thread::sleep(Duration::from_millis(500));
                            stop.store(true, SeqCst);
                            (
                                "200 OK",
                                r#"{"id":"fixture","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"fixture response"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#,
                            )
                        } else {
                            (
                                "200 OK",
                                r#"{"object":"list","data":[{"id":"fixture-model"}]}"#,
                            )
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });
    let (server, admin, control) =
        gateway_at(&temp, page.clone(), &format!("http://{upstream_addr}"));
    let base = format!("http://{}", server.addr());
    let first = Credentials {
        account: "fixture-first-account".to_string(),
        password: "fixture-first-password".to_string(),
    };
    admin.submit(&base, &control, Some(&first)).unwrap();
    let first_round = wait_valid(&admin, &base, &control).round.unwrap();

    let request_base = base.clone();
    let request = thread::spawn(move || {
        match ureq::post(&format!("{request_base}/v1/chat/completions")).send_json(
            serde_json::json!({
                "model": "fixture-model",
                "messages": [{"role": "user", "content": "fixture"}]
            }),
        ) {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => {
                panic!(
                    "model request failed: {}",
                    response.into_string().unwrap_or_default()
                )
            }
            Err(error) => panic!("model request transport failure: {error}"),
        }
    });
    started_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("model request did not start");

    let next = Credentials {
        account: "fixture-next-account".to_string(),
        password: "fixture-next-password".to_string(),
    };
    sync_verified_login_credentials(
        &admin,
        &base,
        &control,
        first_round,
        &temp.path().join("credentials.json"),
        Some(&next),
    )
    .unwrap();

    let response = request.join().unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.into_json::<serde_json::Value>().unwrap()["id"],
        "fixture"
    );
    upstream.join().unwrap();
}
