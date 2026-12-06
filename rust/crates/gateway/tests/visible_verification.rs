//! Explicit real-Edge regression: a visible login keeps the same window while
//! the pending token cannot be verified, then closes and saves it on success.
#![cfg(windows)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use um_gateway::login::profile::acquire_profile_lock;
use um_gateway::login::{
    BrowserUnavailable, CredentialProbe, CredentialSink, CredentialVerdict, LaunchRequest,
    LoginBrowser, LoginBrowserFactory, LoginConfig, LoginFailure, LoginPage, LoginService,
    SystemBrowserFactory,
};
use um_gateway::reauth::{ReauthTrigger, ReauthenticationProvider};

struct CountingFactory {
    inner: SystemBrowserFactory,
    launches: AtomicUsize,
    headful_launches: AtomicUsize,
    closes: Arc<AtomicUsize>,
}

impl CountingFactory {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: SystemBrowserFactory,
            launches: AtomicUsize::new(0),
            headful_launches: AtomicUsize::new(0),
            closes: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn launches(&self) -> usize {
        self.launches.load(Ordering::SeqCst)
    }

    fn closes(&self) -> usize {
        self.closes.load(Ordering::SeqCst)
    }
}

struct CountingBrowser {
    inner: Box<dyn LoginBrowser>,
    closes: Arc<AtomicUsize>,
}

impl LoginBrowser for CountingBrowser {
    fn page(&self) -> &dyn LoginPage {
        self.inner.page()
    }

    fn close(&mut self) -> Result<(), String> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        self.inner.close()
    }
}

impl LoginBrowserFactory for CountingFactory {
    fn resolve_browser(&self) -> Result<std::path::PathBuf, BrowserUnavailable> {
        self.inner.resolve_browser()
    }

    fn launch(&self, request: &LaunchRequest) -> Result<Box<dyn LoginBrowser>, LoginFailure> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        let mut request = request.clone();
        // The login driver navigates the fixture after attaching to DevTools.
        request.initial_url = "about:blank".to_string();
        let inner = self.inner.launch(&request)?;
        if request.headful {
            self.headful_launches.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Box::new(CountingBrowser {
            inner,
            closes: Arc::clone(&self.closes),
        }))
    }

    fn cleanup_profile(&self, profile_dir: &std::path::Path) {
        self.inner.cleanup_profile(profile_dir);
    }
}

struct ShortOutageProbe {
    calls: AtomicUsize,
    first_call: Mutex<Option<Instant>>,
    outage: Duration,
}

impl ShortOutageProbe {
    fn new(outage: Duration) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            first_call: Mutex::new(None),
            outage,
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl CredentialProbe for ShortOutageProbe {
    fn classify(&self, _bearer: &str) -> CredentialVerdict {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut first_call = self.first_call.lock().expect("probe first call");
        let first = *first_call.get_or_insert_with(Instant::now);
        if first.elapsed() < self.outage {
            CredentialVerdict::unknown("network_error", None)
        } else {
            CredentialVerdict::valid(200)
        }
    }
}

#[derive(Default)]
struct RecordingSink {
    tokens: Mutex<Vec<String>>,
}

impl RecordingSink {
    fn tokens(&self) -> Vec<String> {
        self.tokens.lock().expect("sink tokens").clone()
    }
}

impl CredentialSink for RecordingSink {
    fn publish_credential(&self, token: &str, _api_key: Option<&str>) {
        self.tokens
            .lock()
            .expect("sink tokens")
            .push(token.to_string());
    }
}

fn serve_token_page() -> (String, Arc<AtomicBool>) {
    serve_page("<!doctype html><title>UM verification fixture</title><script>\
                localStorage.setItem('token','pending-token')\
                </script>")
}

fn serve_page(body: &'static str) -> (String, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback fixture");
    listener.set_nonblocking(true).expect("nonblocking fixture");
    let base = format!("http://{}", listener.local_addr().expect("fixture addr"));
    let stopped = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::clone(&stopped);
    thread::spawn(move || {
        while !stop_server.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("loopback fixture: {error}"),
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("fixture read timeout");
            let mut raw = Vec::new();
            let mut buffer = [0u8; 1024];
            while raw.len() < 16384 {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(length) => raw.extend_from_slice(&buffer[..length]),
                }
                if raw.windows(4).any(|part| part == b"\r\n\r\n") {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (base, stopped)
}

#[test]
#[ignore = "uses real headless Edge with an isolated profile and a loopback fixture"]
fn headless_edge_records_why_the_openwebui_control_was_not_unique() {
    for (body, counts) in [
        ("<!doctype html><p>Sign in</p>", "matched=0 visible=0"),
        (
            "<!doctype html><button hidden>Continue with UMPASS</button>",
            "matched=1 visible=0",
        ),
        (
            "<!doctype html><button>Continue with UMPASS</button><button>使用 UMPASS 继续</button>",
            "matched=2 visible=2",
        ),
    ] {
        let (base, stopped) = serve_page(body);
        let temp = support::TempDir::new("um-edge-openwebui-controls-");
        let mut config = login_config(base.clone(), &temp);
        config.idle_timeout = Duration::from_secs(2);
        let history_path = temp.path().join("login-history.jsonl");
        config.login_history_file = Some(history_path.clone());
        let sink = Arc::new(RecordingSink::default());
        let service = LoginService::new(
            config,
            CountingFactory::new(),
            ShortOutageProbe::new(Duration::ZERO),
            sink.clone(),
        );
        service.note_probe("rejected", None, Some(401));
        let _ = service.reauthenticate_for(
            Instant::now() + Duration::from_secs(20),
            ReauthTrigger::AuthWatch,
        );
        stopped.store(true, Ordering::SeqCst);
        assert_eq!(service.status()["error"], "idle_timeout");
        assert!(sink.tokens().is_empty());
        let history = std::fs::read_to_string(history_path).expect("login round history");
        assert!(history.contains(counts), "expected {counts} in {history}");
        assert!(!history.contains(&base));
    }
}

fn login_config(base_url: String, temp: &support::TempDir) -> LoginConfig {
    LoginConfig {
        role: um_gateway::config::Role::Local,
        desktop_instance: false,
        base_url,
        token_file: temp.path().join("token.json"),
        profile_dir: temp.path().join("profile"),
        display_file: temp.path().join("login-display.env"),
        login_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(100),
        click_observe_timeout: Duration::from_millis(500),
        stage_settle_timeout: Duration::from_millis(500),
        max_clicks_per_stage: 2,
        navigation_attempts: 1,
        attempt_window: Duration::from_secs(900),
        max_attempts_per_window: 3,
        max_sessions: 6,
        browser_disabled: false,
        recovery_retry_interval: Duration::from_secs(1800),
        recovery_retry_max_per_day: 3,
        auth_state_file: None,
        login_history_file: None,
        um_account: String::new(),
        um_password: String::new(),
    }
}

#[test]
#[ignore = "opens a real visible Edge window; only uses an isolated profile and loopback fixture"]
fn a_visible_edge_window_survives_a_short_verification_outage() {
    check_visible_window_during_verification(false);
}

#[test]
#[ignore = "opens a real visible Edge window; only uses an isolated profile and loopback fixture"]
fn a_visible_request_reopens_the_background_edge_in_the_same_round() {
    check_visible_window_during_verification(true);
}

fn check_visible_window_during_verification(takeover: bool) {
    let temp = support::TempDir::new("um-rust-visible-window-");
    let (base, stopped) = serve_token_page();
    let factory = CountingFactory::new();
    let probe = ShortOutageProbe::new(Duration::from_secs(if takeover { 10 } else { 2 }));
    let sink = Arc::new(RecordingSink::default());
    let service = LoginService::new(
        login_config(base, &temp),
        factory.clone(),
        probe.clone(),
        sink.clone(),
    );

    let started = service.start_explicit(!takeover);
    if takeover {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let status = service.status();
            if status["login"]["phase"] == "verifying_login" {
                assert_eq!(factory.headful_launches.load(Ordering::SeqCst), 0);
                let joined = service.start_explicit(true);
                assert_eq!(joined["recovery"]["round"], started["recovery"]["round"]);
                assert_eq!(joined["login_window_deadline_epoch"], started["login_window_deadline_epoch"]);
                break;
            }
            assert!(Instant::now() < deadline, "headless Edge did not reach verification: {status}");
            thread::sleep(Duration::from_millis(100));
        }
    }
    let expected_launches = if takeover { 2 } else { 1 };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = service.status();
        if status["login"]["phase"] == json!("verifying_login")
            && probe.calls() >= 2
            && factory.headful_launches.load(Ordering::SeqCst) == 1
        {
            assert_eq!(status["state"], json!("logging_in"));
            assert_eq!(factory.launches(), expected_launches, "核验复查期间不得重开可见窗口");
            assert!(
                !temp.path().join("token.json").exists(),
                "未核验的凭据不得落盘"
            );
            assert!(
                acquire_profile_lock(&temp.path().join("profile")).is_err(),
                "窗口保留期间 profile 锁必须仍被持有"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "real Edge did not enter verification: {status}"
        );
        thread::sleep(Duration::from_millis(200));
    }

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let status = service.status();
        if status["state"] == json!("valid") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "real Edge login did not finish: {status}"
        );
        thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(factory.launches(), expected_launches);
    assert_eq!(factory.closes(), expected_launches);
    assert_eq!(service.status()["recovery"]["round"], started["recovery"]["round"]);
    assert_eq!(sink.tokens(), vec!["pending-token".to_string()]);
    let lock =
        acquire_profile_lock(&temp.path().join("profile")).expect("本轮结束后必须释放 profile 锁");
    drop(lock);
    stopped.store(true, Ordering::SeqCst);
}
