//! #79: the local model catalog appends virtual effort variants.
//!
//! The default catalog appends `<base>-Fast/-Low/-Medium/-High` for every
//! configured base that is present upstream. `X-Chat2Api-Models: raw-fresh` keeps
//! exactly the upstream catalog and marks the response, exactly like Python.

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use support::*;
use um_gateway::config::{GatewayConfig, Role};
use um_gateway::login::{
    BrowserUnavailable, ControlObservation, CredentialField, CredentialProbe, CredentialVerdict,
    LaunchRequest, LoginBrowser, LoginBrowserFactory, LoginFailure, LoginPage, VisibleTarget,
};
use um_gateway::GatewayServer;

#[test]
fn the_default_catalog_appends_virtual_effort_models() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let gateway = start_local_gateway_with(&stub, &temp, |config| {
        config.effort_models = vec!["fixture-model-a".to_string()];
    });

    let response = client_request(gateway.addr, &ClientRequest::get("/v1/models")).expect("models");
    assert_eq!(response.status, 200);
    assert_eq!(response.header("x-chat2api-raw-models"), None);
    let body = response.json();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .expect("catalog data")
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "fixture-model-a",
            "fixture-model-b",
            "fixture-model-a-Fast",
            "fixture-model-a-Low",
            "fixture-model-a-Medium",
            "fixture-model-a-High",
        ]
    );
    let variant = body["data"]
        .as_array()
        .expect("catalog data")
        .iter()
        .find(|model| model["id"] == json!("fixture-model-a-High"))
        .cloned()
        .expect("High variant");
    assert_eq!(variant["name"], json!("fixture-model-a-High"));
}

#[test]
fn raw_fresh_keeps_the_upstream_catalog_and_marks_the_response() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let gateway = start_local_gateway_with(&stub, &temp, |config| {
        config.effort_models = vec!["fixture-model-a".to_string()];
    });

    let response = client_request(
        gateway.addr,
        &ClientRequest::get("/v1/models").header("X-Chat2Api-Models", "raw-fresh"),
    )
    .expect("raw fresh models");
    assert_eq!(response.status, 200);
    assert_eq!(response.header("x-chat2api-raw-models"), Some("1"));
    let body = response.json();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .expect("catalog data")
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["fixture-model-a", "fixture-model-b"]);
}

#[test]
fn an_absent_base_model_never_exposes_variants() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let gateway = start_local_gateway_with(&stub, &temp, |config| {
        config.effort_models = vec!["retired-base".to_string()];
    });

    let response = client_request(gateway.addr, &ClientRequest::get("/v1/models")).expect("models");
    let body = response.json();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .expect("catalog data")
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["fixture-model-a", "fixture-model-b"]);
}

fn start_assembled_local_gateway(
    stub: &StubUpstream,
    temp: &TempDir,
    token: &str,
) -> um_gateway::ServerHandle {
    start_assembled_local_gateway_with_api_key(stub, temp, token, None)
}

fn start_assembled_local_gateway_with_api_key(
    stub: &StubUpstream,
    temp: &TempDir,
    token: &str,
    api_key: Option<&str>,
) -> um_gateway::ServerHandle {
    let document = json!({
        "url": stub.url(),
        "token": token,
        "api_key": api_key,
        "saved_at": "2026-12-18 17:00:00",
    });
    temp.write("token.json", &document.to_string());
    let mut config = GatewayConfig {
        role: Role::Local,
        upstream_base_url: stub.url(),
        upstream_token: token.to_string(),
        control_token_file: Some(temp.write("control.token", CONTROL_TOKEN)),
        token_file: Some(temp.path().join("token.json")),
        profile_dir: Some(temp.path().join("profile")),
        login_display_file: Some(temp.path().join("login-display.env")),
        auth_state_file: Some(temp.path().join("auth-state.json")),
        auth_watch_interval: Some(Duration::from_secs(300)),
        browser_disabled: true,
        ..GatewayConfig::default()
    };
    config.candidate = true;
    GatewayServer::start(config).expect("start assembled gateway")
}

fn auth_status(server: &um_gateway::ServerHandle) -> Value {
    client_request(
        server.addr(),
        &ClientRequest::get("/admin/auth/status").header("X-Admin-Control", CONTROL_TOKEN),
    )
    .expect("auth status")
    .json()
}

#[test]
fn a_current_catalog_401_marks_the_session_needs_login_and_keeps_the_503() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        models_status: 401,
        models_body: Some(json!({"detail": "401 Unauthorized"})),
        ..StubBehaviour::default()
    });
    let server = start_assembled_local_gateway(&stub, &temp, "expired-session-token");
    assert_eq!(auth_status(&server)["state"], json!("valid"));

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 503);
    assert_eq!(
        models.json()["error"]["code"],
        json!("reauthentication_required")
    );

    let status = auth_status(&server);
    assert_eq!(status["state"], json!("needs_login"), "{status}");
    assert_eq!(status["evidence"]["verdict"], json!("rejected"), "{status}");
    assert_eq!(
        status["evidence"]["upstream_status"],
        json!(401),
        "{status}"
    );
    let health = client_request(server.addr(), &ClientRequest::get("/health")).expect("health");
    assert_eq!(
        health.json()["authentication"]["state"],
        json!("needs_login")
    );
}

#[test]
fn a_403_permission_catalog_response_does_not_invalidate_the_session() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        models_status: 403,
        models_body: Some(json!({"detail": "forbidden"})),
        ..StubBehaviour::default()
    });
    let server = start_assembled_local_gateway(&stub, &temp, "saved-session-token");

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 403, "{:?}", models.json());
    assert_eq!(models.json()["error"]["code"], json!("upstream_forbidden"));
    let status = auth_status(&server);
    assert_eq!(status["state"], json!("valid"), "{status}");
    assert_ne!(status["evidence"]["verdict"], json!("rejected"), "{status}");
    let health = client_request(server.addr(), &ClientRequest::get("/health")).expect("health");
    assert_eq!(health.json()["authentication"]["state"], json!("valid"));
    let ready = client_request(server.addr(), &ClientRequest::get("/ready")).expect("ready");
    assert_eq!(ready.status, 503);
    assert_ne!(ready.json()["authentication"], json!("rejected"));
}

#[test]
fn a_late_catalog_401_does_not_invalidate_a_newly_published_session() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let catalogs = stub.intercept_catalog();
    let server = start_assembled_local_gateway(&stub, &temp, "old-session-token");
    let addr = server.addr();
    let request = thread::spawn(move || {
        client_request(addr, &ClientRequest::get("/v1/models")).expect("models request")
    });

    let first = catalogs
        .recv_timeout(Duration::from_secs(2))
        .expect("first catalog request");
    assert_eq!(
        first.authorization.as_deref(),
        Some("Bearer old-session-token")
    );
    server.state().proxy.set_bearer("fresh-session-token");
    first.reply(401, json!({"detail": "401 Unauthorized"}));

    let second = catalogs
        .recv_timeout(Duration::from_secs(2))
        .expect("replacement catalog request");
    assert_eq!(
        second.authorization.as_deref(),
        Some("Bearer fresh-session-token")
    );
    second.reply(200, json!({"data": [{"id": "fixture-model"}]}));
    assert_eq!(request.join().expect("models thread").status, 200);

    let status = auth_status(&server);
    assert_eq!(status["state"], json!("valid"), "{status}");
    assert_ne!(status["evidence"]["verdict"], json!("rejected"), "{status}");
    let health = client_request(server.addr(), &ClientRequest::get("/health")).expect("health");
    assert_eq!(health.json()["authentication"]["state"], json!("valid"));
}

#[test]
fn a_late_catalog_200_cannot_poison_the_new_credentials_cache() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let catalogs = stub.intercept_catalog();
    let server = start_assembled_local_gateway(&stub, &temp, "old-session-token");
    let addr = server.addr();
    let stale = thread::spawn(move || {
        client_request(addr, &ClientRequest::get("/v1/models")).expect("stale models request")
    });

    let first = catalogs
        .recv_timeout(Duration::from_secs(2))
        .expect("first catalog request");
    assert_eq!(
        first.authorization.as_deref(),
        Some("Bearer old-session-token")
    );
    server.state().proxy.set_bearer("fresh-session-token");
    first.reply(200, json!({"data": [{"id": "stale-model"}]}));
    assert_eq!(stale.join().expect("stale models thread").status, 200);

    let addr = server.addr();
    let fresh = thread::spawn(move || {
        client_request(addr, &ClientRequest::get("/v1/models")).expect("fresh models request")
    });
    let second = catalogs
        .recv_timeout(Duration::from_secs(2))
        .expect("fresh catalog request");
    assert_eq!(
        second.authorization.as_deref(),
        Some("Bearer fresh-session-token")
    );
    second.reply(200, json!({"data": [{"id": "fresh-model"}]}));
    let fresh = fresh.join().expect("fresh models thread");
    assert_eq!(fresh.status, 200);
    assert_eq!(fresh.json()["data"][0]["id"], json!("fresh-model"));
}

#[test]
fn a_catalog_permission_denial_does_not_switch_to_a_different_credential() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        models_status: 403,
        models_body: Some(json!({"detail": "forbidden"})),
        ..StubBehaviour::default()
    });
    let server = start_assembled_local_gateway_with_api_key(
        &stub,
        &temp,
        "saved-session-token",
        Some("limited-api-key"),
    );
    let result = client_request(server.addr(), &ClientRequest::get("/v1/models")).unwrap();
    assert_eq!(result.status, 403);
    let seen: Vec<_> = stub
        .seen()
        .into_iter()
        .filter(|request| request.path == "/api/models")
        .filter_map(|request| request.authorization)
        .collect();
    assert_eq!(seen, ["Bearer limited-api-key"]);
    assert!(!server.state().proxy.api_key_rejected());
}

#[test]
fn a_rejected_api_key_falls_back_without_invalidating_the_session() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let server = start_assembled_local_gateway_with_api_key(
        &stub,
        &temp,
        "valid-session-token",
        Some("rejected-token"),
    );

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 200, "{:?}", models.json());
    let seen: Vec<String> = stub
        .seen()
        .into_iter()
        .filter(|request| request.path == "/api/models")
        .filter_map(|request| request.authorization)
        .collect();
    assert_eq!(
        seen,
        vec![
            "Bearer rejected-token".to_string(),
            "Bearer valid-session-token".to_string(),
        ]
    );
    let status = auth_status(&server);
    assert_eq!(status["state"], json!("valid"), "{status}");
    assert_ne!(status["evidence"]["verdict"], json!("rejected"), "{status}");
}

#[test]
fn a_network_error_catalog_response_does_not_invalidate_the_session() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        drop_connection: true,
        ..StubBehaviour::default()
    });
    let server = start_assembled_local_gateway(&stub, &temp, "saved-session-token");

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 502, "{:?}", models.json());
    let status = auth_status(&server);
    assert_eq!(status["state"], json!("valid"), "{status}");
    assert_ne!(status["evidence"]["verdict"], json!("rejected"), "{status}");
    let health = client_request(server.addr(), &ClientRequest::get("/health")).expect("health");
    assert_eq!(health.json()["authentication"]["state"], json!("valid"));
}

#[test]
fn a_missing_credential_catalog_rejection_keeps_the_session_needs_login() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        models_status: 401,
        models_body: Some(json!({"detail": "401 Unauthorized"})),
        ..StubBehaviour::default()
    });
    let server = start_assembled_local_gateway(&stub, &temp, "");
    assert_eq!(auth_status(&server)["state"], json!("needs_login"));

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 503);
    assert_eq!(
        models.json()["error"]["code"],
        json!("reauthentication_required")
    );
    assert_eq!(auth_status(&server)["state"], json!("needs_login"));
    let health = client_request(server.addr(), &ClientRequest::get("/health")).expect("health");
    assert_eq!(
        health.json()["authentication"]["state"],
        json!("needs_login")
    );
}

#[test]
fn a_403_authentication_text_catalog_rejection_marks_the_session_needs_login() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        models_status: 403,
        models_body: Some(json!({"detail": "Not authenticated"})),
        ..StubBehaviour::default()
    });
    let server = start_assembled_local_gateway(&stub, &temp, "saved-session-token");

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 503);
    assert_eq!(
        models.json()["error"]["code"],
        json!("reauthentication_required")
    );
    let status = auth_status(&server);
    assert_eq!(status["state"], json!("needs_login"), "{status}");
    assert_eq!(status["evidence"]["verdict"], json!("rejected"), "{status}");
    assert_eq!(
        status["evidence"]["upstream_status"],
        json!(403),
        "{status}"
    );
}

#[test]
fn a_rejected_catalog_never_falls_back_to_a_cached_catalog() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let server = start_assembled_local_gateway(&stub, &temp, "saved-session-token");
    let first =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("first catalog");
    assert_eq!(first.status, 200);

    stub.set(StubBehaviour {
        models_status: 401,
        models_body: Some(json!({"detail": "401 Unauthorized"})),
        ..StubBehaviour::default()
    });
    let rejected =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("rejected catalog");
    assert_eq!(rejected.status, 503);
    assert_eq!(
        rejected.json()["error"]["code"],
        json!("reauthentication_required")
    );
    assert_eq!(auth_status(&server)["state"], json!("needs_login"));
}

struct FixturePage {
    url: String,
    token: Mutex<Option<String>>,
    clicked: AtomicBool,
}

impl FixturePage {
    fn set_token(&self, token: Option<&str>) {
        *self.token.lock().expect("fixture token") = token.map(str::to_string);
    }
}

impl LoginPage for FixturePage {
    fn url(&self) -> String {
        self.url.clone()
    }

    fn is_closed(&self) -> bool {
        false
    }

    fn read_token(&self) -> Option<String> {
        self.token.lock().expect("fixture token").clone()
    }

    fn drop_token(&self) -> Result<(), String> {
        self.set_token(None);
        Ok(())
    }

    fn reload(&self) -> Result<(), String> {
        Ok(())
    }

    fn wait(&self, _duration: Duration) -> Result<(), String> {
        Ok(())
    }

    fn bring_to_front(&self) -> Result<(), String> {
        Ok(())
    }

    fn goto(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }

    fn any_visible(&self, _selectors: &[&str]) -> bool {
        false
    }

    fn any_visible_text(&self, _selectors: &[&str]) -> bool {
        false
    }

    fn credential_field(&self, _selectors: &[&str]) -> CredentialField {
        CredentialField::Missing
    }

    fn observe_controls(&self, _selectors: &[&str]) -> Option<ControlObservation> {
        (!self.clicked.load(Ordering::SeqCst)).then(|| ControlObservation {
            matched: 1,
            visible: 1,
            target: Some(VisibleTarget {
                selector: "button:has-text(\"Continue with UMPASS\")".to_string(),
                index: 0,
            }),
        })
    }

    fn click(&self, _target: &VisibleTarget) -> Result<(), String> {
        self.clicked.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn fill(&self, _selectors: &[&str], _value: &str) -> Result<(), String> {
        Ok(())
    }
}

struct FixtureBrowser {
    page: Arc<FixturePage>,
}

impl LoginBrowser for FixtureBrowser {
    fn page(&self) -> &dyn LoginPage {
        self.page.as_ref()
    }

    fn close(&mut self) -> Result<(), String> {
        Ok(())
    }
}

struct FixtureFactory {
    page: Arc<FixturePage>,
    launches: Arc<AtomicUsize>,
}

impl LoginBrowserFactory for FixtureFactory {
    fn resolve_browser(&self) -> Result<PathBuf, BrowserUnavailable> {
        Ok(PathBuf::from("fixture-browser"))
    }

    fn launch(&self, _request: &LaunchRequest) -> Result<Box<dyn LoginBrowser>, LoginFailure> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FixtureBrowser {
            page: Arc::clone(&self.page),
        }))
    }

    fn cleanup_profile(&self, _profile_dir: &Path) {}
}

struct FixtureProbe;

impl CredentialProbe for FixtureProbe {
    fn classify(&self, bearer: &str) -> CredentialVerdict {
        if bearer.is_empty() {
            CredentialVerdict::needs_login()
        } else {
            CredentialVerdict::valid(200)
        }
    }
}

#[test]
fn shutting_down_the_catalog_gateway_releases_the_login_driver() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    let factory = Arc::new(FixtureFactory {
        page: Arc::new(FixturePage {
            url: stub.url(),
            token: Mutex::new(None),
            clicked: AtomicBool::new(false),
        }),
        launches: Arc::new(AtomicUsize::new(0)),
    });
    let driver = Arc::downgrade(&factory);
    let config = GatewayConfig {
        candidate: true,
        role: Role::Local,
        upstream_base_url: stub.url(),
        control_token_file: Some(temp.write("control.token", CONTROL_TOKEN)),
        token_file: Some(temp.path().join("token.json")),
        profile_dir: Some(temp.path().join("profile")),
        auth_state_file: Some(temp.path().join("auth-state.json")),
        login_display_file: Some(temp.path().join("login-display.env")),
        ..GatewayConfig::default()
    };
    let server = GatewayServer::start_with_login(config, factory, Arc::new(FixtureProbe))
        .expect("gateway with login driver");
    drop(server);
    assert!(
        driver.upgrade().is_none(),
        "停机后登录驱动仍被目录拒绝回调持有"
    );
}

#[test]
fn a_current_catalog_401_starts_one_assembled_background_login_and_restores_the_catalog() {
    let temp = TempDir::new(unique_temp_prefix());
    let stub = StubUpstream::start();
    stub.set(StubBehaviour {
        models_status: 401,
        models_body: Some(json!({"detail": "401 Unauthorized"})),
        ..StubBehaviour::default()
    });
    let document = json!({
        "url": stub.url(),
        "token": "old-session-token",
        "api_key": Value::Null,
        "saved_at": "2026-12-18 17:00:00",
    });
    temp.write("token.json", &document.to_string());
    let page = Arc::new(FixturePage {
        url: stub.url(),
        token: Mutex::new(None),
        clicked: AtomicBool::new(false),
    });
    let launches = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(FixtureFactory {
        page: Arc::clone(&page),
        launches: Arc::clone(&launches),
    });
    let mut config = GatewayConfig {
        role: Role::Local,
        upstream_base_url: stub.url(),
        upstream_token: "old-session-token".to_string(),
        control_token_file: Some(temp.write("control.token", CONTROL_TOKEN)),
        token_file: Some(temp.path().join("token.json")),
        profile_dir: Some(temp.path().join("profile")),
        login_display_file: Some(temp.path().join("login-display.env")),
        auth_state_file: Some(temp.path().join("auth-state.json")),
        auth_watch_interval: Some(Duration::from_secs(300)),
        login_timeout: Duration::from_secs(3),
        login_idle_timeout: Duration::from_secs(2),
        login_poll_interval: Duration::from_millis(5),
        login_navigation_attempts: 1,
        login_click_observe_timeout: Duration::from_millis(20),
        login_stage_settle_timeout: Duration::from_secs(2),
        login_max_clicks_per_stage: 2,
        ..GatewayConfig::default()
    };
    config.candidate = true;
    let server = GatewayServer::start_with_login(config, factory, Arc::new(FixtureProbe))
        .expect("start assembled login gateway");
    assert_eq!(auth_status(&server)["state"], json!("valid"));

    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("models request");
    assert_eq!(models.status, 503);
    assert_eq!(
        models.json()["error"]["code"],
        json!("reauthentication_required")
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while launches.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "background login must start");
        thread::sleep(Duration::from_millis(5));
    }
    let pending = auth_status(&server);
    assert_ne!(pending["state"], json!("valid"), "{pending}");
    assert_eq!(launches.load(Ordering::SeqCst), 1);

    page.set_token(Some("fresh-session-token"));
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let status = auth_status(&server);
        if status["state"] == json!("valid") {
            break;
        }
        assert!(Instant::now() < deadline, "login did not restore: {status}");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(launches.load(Ordering::SeqCst), 1);

    stub.set(StubBehaviour::default());
    let models =
        client_request(server.addr(), &ClientRequest::get("/v1/models")).expect("restored models");
    assert_eq!(models.status, 200);
    assert!(stub.seen().iter().any(|request| {
        request.path == "/api/models"
            && request.authorization.as_deref() == Some("Bearer fresh-session-token")
    }));
}
