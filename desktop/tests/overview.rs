use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use um_desktop::gateway::{GatewayState, GatewayStatus};
use um_desktop::overview::{
    read_fault_history, read_overview, read_overview_with_status, status_line, Card, HttpProbe,
    Overview, OverviewPoller, Probe, ProbeFailure, Tone,
};

mod common;
use common::TempDir;

struct FakeProbe {
    gateway: Result<Value, String>,
    urls: RefCell<Vec<String>>,
}

struct TypedProbe {
    result: Result<Value, ProbeFailure>,
}

impl Probe for TypedProbe {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        Err("fixture: raw read not used".to_string())
    }

    fn get_json_typed(&self, _url: &str) -> Result<Value, ProbeFailure> {
        self.result.clone()
    }
}

impl FakeProbe {
    fn new(gateway: Result<Value, String>) -> Self {
        Self {
            gateway,
            urls: RefCell::new(Vec::new()),
        }
    }
}

impl Probe for FakeProbe {
    fn get_json(&self, url: &str) -> Result<Value, String> {
        self.urls.borrow_mut().push(url.to_string());
        self.gateway.clone()
    }
}

fn gateway_health(authentication: Value, upstream: Value) -> Value {
    json!({
        "status": "ok",
        "models": 3,
        "authentication": authentication,
        "upstream": {"name": "UM"},
        "upstream_reachability": upstream,
    })
}

fn supervision() -> Card {
    Card {
        label: "网关监督",
        value: "运行中".to_string(),
        detail: "App 拉起并监督".to_string(),
        tone: Tone::Good,
    }
}

fn read(gateway: Result<Value, String>) -> Overview {
    read_overview(
        &FakeProbe::new(gateway),
        "http://127.0.0.1:7999",
        supervision(),
    )
}

fn status(state: GatewayState) -> GatewayStatus {
    GatewayStatus {
        state,
        port: 7999,
        base_url: "http://127.0.0.1:7999".to_string(),
        supervision_log: PathBuf::from("desktop.log"),
    }
}

#[test]
fn missing_probe_credentials_are_explained_without_exposing_internal_codes() {
    let overview = read(Ok(gateway_health(
        json!({"state":"valid"}),
        json!({"state":"unknown","reason":"no_local_credential"}),
    )));
    assert_eq!(overview.upstream.detail, "上次检查时尚无凭据，等待重新核验");
    assert_eq!(overview.upstream.value, "未知");
}

#[test]
fn a_reachable_503_is_not_a_healthy_service() {
    let overview = read(Ok(gateway_health(
        json!({"state":"valid"}),
        json!({"state":"ok","upstream_status":503,"reason":"upstream_5xx"}),
    )));
    assert_eq!(overview.upstream.value, "服务异常");
    assert_eq!(overview.upstream.tone, Tone::Bad);
}

#[test]
fn first_open_without_credentials_shows_not_logged_in() {
    let overview = read(Ok(gateway_health(
        json!({"state": "missing", "label": "未配置"}),
        json!({"state": "unknown"}),
    )));
    assert_eq!(overview.account_label, "尚未登录");
    assert_eq!(overview.auth.value, "尚未登录");
    assert_eq!(overview.account_tone, Tone::Warn);
}

#[test]
fn auth_card_uses_human_readable_states_and_never_echoes_unknown_values() {
    for (state, label, tone) in [
        ("needs_login", "需要登录", Tone::Warn),
        ("logging_in", "登录中", Tone::Neutral),
        ("cancelled", "已取消登录", Tone::Neutral),
        ("unknown", "未知", Tone::Warn),
        ("TEST-UNEXPECTED-STATE", "未知", Tone::Warn),
    ] {
        let overview = read(Ok(gateway_health(
            json!({"state": state, "label": "TEST-PRIVATE-LABEL"}),
            json!({"state": "ok"}),
        )));
        assert_eq!(overview.auth.value, label, "{state}");
        assert_eq!(overview.auth.tone, tone, "{state}");
        assert_eq!(overview.auth.value, overview.account_label);
        assert_eq!(overview.auth.detail, overview.account_detail);
        assert_eq!(overview.auth.tone, overview.account_tone);
        assert!(!overview.auth.detail.is_empty());
        assert!(!overview.auth.detail.contains(state), "{state}");
        assert!(!overview.auth.detail.contains("TEST-"));
    }
}

#[test]
fn valid_credentials_show_logged_in_with_the_label() {
    let overview = read(Ok(gateway_health(
        json!({"state": "valid", "label": "someone@um.edu.mo"}),
        json!({"state": "ok", "upstream_status": 200}),
    )));
    assert_eq!(overview.account_label, "已登录");
    assert!(overview.account_detail.contains("someone@um.edu.mo"));
    assert_eq!(overview.account_tone, Tone::Good);
}

#[test]
fn expired_credentials_are_not_reported_as_not_logged_in() {
    let overview = read(Ok(gateway_health(
        json!({"state": "expired"}),
        json!({"state": "ok"}),
    )));
    assert_eq!(overview.account_label, "登录已过期");
    assert_ne!(overview.account_label, "尚未登录");
    assert_eq!(overview.account_tone, Tone::Warn);
}

#[test]
fn failed_authentication_maps_consistently_in_overview_and_account_label() {
    let overview = read(Ok(gateway_health(
        json!({"state": "failed"}),
        json!({"state": "ok"}),
    )));
    assert_eq!(overview.auth.value, "认证失败");
    assert_eq!(overview.account_label, "认证失败");
    assert_eq!(overview.auth.tone, Tone::Bad);
    assert_eq!(overview.account_tone, Tone::Bad);
    assert!(overview.auth.detail.contains("UM 登录记录"));
}

#[test]
fn gateway_failure_keeps_the_reason_and_never_becomes_normal() {
    let overview = read(Err("本机网关: connection refused".to_string()));
    assert_eq!(overview.gateway.value, "不可用");
    assert_eq!(overview.gateway.tone, Tone::Bad);
    assert!(overview.gateway.detail.contains("connection refused"));
    assert_eq!(overview.account_label, "未知");
    assert_ne!(overview.account_label, "尚未登录");
    assert_eq!(overview.auth.value, "未知");
    assert!(overview.auth.detail.contains("本机网关"));
    assert_eq!(overview.upstream.value, "未知");
    assert_eq!(overview.upstream.tone, Tone::Warn);
    assert!(overview
        .failures
        .iter()
        .any(|failure| failure.contains("本机网关")));
}

#[test]
fn the_supervision_card_is_supplied_by_the_supervisor() {
    let overview = read(Ok(gateway_health(
        json!({"state": "valid"}),
        json!({"state": "ok"}),
    )));
    assert_eq!(overview.supervision, supervision());
}

#[test]
fn missing_model_count_is_unknown_not_zero() {
    let overview = read(Ok(json!({
        "status": "ok",
        "authentication": {"state": "valid"},
        "upstream_reachability": {"state": "ok"},
    })));
    assert!(overview.gateway.detail.contains("未知"));
    assert!(!overview.gateway.detail.contains("模型 0"));
}

#[test]
fn zero_models_is_a_real_zero() {
    let overview = read(Ok(json!({
        "status": "ok",
        "models": 0,
        "authentication": {"state": "valid"},
        "upstream_reachability": {"state": "ok"},
    })));
    assert!(overview.gateway.detail.contains("模型 0"));
}

#[test]
fn unhealthy_gateway_status_is_not_folded_into_running() {
    let overview = read(Ok(json!({
        "status": "degraded",
        "models": 2,
        "authentication": {"state": "valid"},
        "upstream_reachability": {"state": "ok"},
    })));
    assert_eq!(overview.gateway.value, "异常");
    assert_eq!(overview.gateway.tone, Tone::Bad);
    assert!(overview.gateway.detail.contains("degraded"));
}

#[test]
fn unknown_upstream_keeps_its_reason() {
    let overview = read(Ok(gateway_health(
        json!({"state": "valid"}),
        json!({"state": "unknown", "reason": "probe_timeout"}),
    )));
    assert_eq!(overview.upstream.value, "未知");
    assert_eq!(overview.upstream.tone, Tone::Warn);
    assert!(overview.upstream.detail.contains("probe_timeout"));
}

#[test]
fn reachable_upstream_shows_http_status() {
    let overview = read(Ok(gateway_health(
        json!({"state": "valid"}),
        json!({"state": "ok", "upstream_status": 200}),
    )));
    assert_eq!(overview.upstream.value, "可达");
    assert_eq!(overview.upstream.tone, Tone::Good);
    assert!(overview.upstream.detail.contains("HTTP 200"));
}

#[test]
fn reads_only_the_instance_gateway_health_route() {
    let probe = FakeProbe::new(Ok(gateway_health(
        json!({"state": "valid"}),
        json!({"state": "ok"}),
    )));
    let _ = read_overview(&probe, "http://127.0.0.1:7999", supervision());
    let urls = probe.urls.borrow();
    assert_eq!(urls.as_slice(), ["http://127.0.0.1:7999/health"]);
}

#[test]
fn gateway_um_login_and_upstream_are_reported_independently() {
    let overview = read(Ok(gateway_health(
        json!({"state": "missing", "label": "未配置"}),
        json!({"state": "ok", "upstream_status": 200}),
    )));
    assert_eq!(overview.gateway.value, "运行中");
    assert_eq!(overview.account_label, "尚未登录");
    assert_eq!(overview.upstream.value, "可达");
    assert_eq!(overview.upstream.tone, Tone::Good);
}

#[test]
fn status_line_lists_failures_instead_of_claiming_normal() {
    let overview = read(Err("本机网关: timeout".to_string()));
    let line = status_line(&overview);
    assert!(line.contains("本机网关"));
    assert!(!line.contains("状态正常"));
}

#[test]
fn starting_and_stopped_remain_warnings_without_a_refresh_failure() {
    for state in [GatewayState::Starting, GatewayState::Stopped] {
        let probe = FakeProbe::new(Err("连接被拒绝".to_string()));
        let overview = read_overview_with_status(&probe, "http://127.0.0.1:7999", &status(state));
        assert_eq!(overview.gateway.tone, Tone::Warn);
        assert!(overview.failures.is_empty(), "{:?}", overview.failures);
        assert!(!overview.gateway.detail.contains("连接被拒绝"));
    }
}

#[test]
fn occupied_port_not_ready_and_stopped_keep_distinct_summaries() {
    let cases = [
        (
            GatewayState::PortInUse {
                port: 7999,
                reason: "fixture occupied".to_string(),
            },
            "端口被占用",
            Tone::Bad,
        ),
        (
            GatewayState::HealthTimeout {
                reason: "fixture not ready".to_string(),
            },
            "启动未就绪",
            Tone::Bad,
        ),
        (GatewayState::Stopped, "已停止", Tone::Warn),
    ];
    for (state, expected, tone) in cases {
        let probe = FakeProbe::new(Err("连接被拒绝".to_string()));
        let overview = read_overview_with_status(&probe, "http://127.0.0.1:7999", &status(state));
        assert_eq!(overview.gateway.value, expected);
        assert_eq!(overview.gateway.tone, tone);
        assert!(!overview.gateway.detail.contains("连接被拒绝"));
    }
}

#[test]
fn running_health_failures_use_typed_results_without_echoing_body_text() {
    let secret = "untrusted-body-secret";
    let unhealthy = TypedProbe {
        result: Ok(json!({
            "status": secret,
            "authentication": {"state": "valid"},
            "upstream_reachability": {"state": "ok"},
        })),
    };
    let overview = read_overview_with_status(
        &unhealthy,
        "http://127.0.0.1:7999",
        &status(GatewayState::Running {
            ownership: um_desktop::gateway::Ownership::Managed,
        }),
    );
    assert_eq!(overview.gateway.value, "健康接口失败");
    assert!(!overview.gateway.detail.contains(secret));
    assert!(overview.gateway.detail.contains("异常状态"));

    let refused = TypedProbe {
        result: Err(ProbeFailure::ConnectionRefused),
    };
    let overview = read_overview_with_status(
        &refused,
        "http://127.0.0.1:7999",
        &status(GatewayState::Running {
            ownership: um_desktop::gateway::Ownership::Managed,
        }),
    );
    assert!(overview.gateway.detail.contains("健康接口拒绝连接"));
}

#[test]
fn running_status_must_match_the_address_and_port_before_probing() {
    for (status, base_url) in [
        (
            {
                let mut status = status(GatewayState::Running {
                    ownership: um_desktop::gateway::Ownership::Managed,
                });
                status.port = 7998;
                status
            },
            "http://127.0.0.1:7999",
        ),
        (
            {
                let mut status = status(GatewayState::Running {
                    ownership: um_desktop::gateway::Ownership::Managed,
                });
                status.base_url = "http://192.0.2.1:7999".to_string();
                status
            },
            "http://192.0.2.1:7999",
        ),
        (
            {
                let mut status = status(GatewayState::Running {
                    ownership: um_desktop::gateway::Ownership::Managed,
                });
                status.port = 0;
                status.base_url = "http://127.0.0.1:0".to_string();
                status
            },
            "http://127.0.0.1:0",
        ),
    ] {
        let probe = FakeProbe::new(Ok(gateway_health(
            json!({"state": "valid"}),
            json!({"state": "ok"}),
        )));
        let overview = read_overview_with_status(&probe, base_url, &status);
        assert!(probe.urls.borrow().is_empty(), "{base_url}");
        assert_eq!(overview.auth.value, "未知");
        assert_eq!(overview.upstream.value, "未知");
    }
}

#[test]
fn mismatched_running_status_is_unknown_for_the_current_target() {
    for (status, base_url) in [
        (
            {
                let mut status = status(GatewayState::Running {
                    ownership: um_desktop::gateway::Ownership::Managed,
                });
                status.port = 7998;
                status
            },
            "http://127.0.0.1:7999",
        ),
        (
            {
                let mut status = status(GatewayState::Running {
                    ownership: um_desktop::gateway::Ownership::Managed,
                });
                status.base_url = "http://192.0.2.1:7999".to_string();
                status
            },
            "http://192.0.2.1:7999",
        ),
        (
            {
                let mut status = status(GatewayState::Running {
                    ownership: um_desktop::gateway::Ownership::Managed,
                });
                status.port = 0;
                status.base_url = "http://127.0.0.1:0".to_string();
                status
            },
            "http://127.0.0.1:0",
        ),
    ] {
        let probe = FakeProbe::new(Ok(gateway_health(
            json!({"state": "valid"}),
            json!({"state": "ok"}),
        )));
        let overview = read_overview_with_status(&probe, base_url, &status);
        assert_eq!(overview.gateway.value, "未知", "{base_url}");
        assert_ne!(overview.gateway.value, "运行中", "{base_url}");
        assert!(
            overview.gateway.detail.contains("不一致"),
            "{}",
            overview.gateway.detail
        );
        assert_eq!(overview.supervision.value, "运行中", "{base_url}");
        assert!(!overview.failures.is_empty(), "{base_url}");
        assert!(probe.urls.borrow().is_empty(), "{base_url}");
    }
}

#[test]
fn http_probe_classifies_loopback_timeout_refusal_and_invalid_json() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("timeout listener");
    let address = listener.local_addr().expect("timeout address");
    let server = thread::spawn(move || {
        let (_stream, _) = listener.accept().expect("timeout request");
        thread::sleep(Duration::from_millis(250));
    });
    let probe = HttpProbe::with_timeout(Duration::from_millis(40));
    assert_eq!(
        probe.get_json_typed(&format!("http://{address}/health")),
        Err(ProbeFailure::Timeout)
    );
    server.join().expect("timeout server");

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("refused listener");
    let address = listener.local_addr().expect("refused address");
    drop(listener);
    let probe = HttpProbe::with_timeout(Duration::from_millis(100));
    assert_eq!(
        probe.get_json_typed(&format!("http://{address}/health")),
        Err(ProbeFailure::ConnectionRefused)
    );

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("invalid listener");
    let address = listener.local_addr().expect("invalid address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("invalid request");
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n{bad")
            .expect("invalid response");
    });
    let probe = HttpProbe::with_timeout(Duration::from_millis(500));
    assert_eq!(
        probe.get_json_typed(&format!("http://{address}/health")),
        Err(ProbeFailure::InvalidResponse)
    );
    server.join().expect("invalid server");
}

#[test]
fn the_overview_reader_reads_only_on_a_new_epoch_and_after_resume() {
    let mut poller = OverviewPoller::new();
    assert!(
        poller.should_read(false, 0),
        "the initial read still loads the cards"
    );
    assert!(
        !poller.should_read(false, 0),
        "the reader never polls on its own once the first read landed"
    );
    assert!(
        !poller.should_read(true, 0),
        "a hidden or minimized window pauses the reader"
    );
    assert!(
        !poller.should_read(true, 1),
        "an epoch queued while hidden must not apply overview data"
    );
    assert!(
        poller.should_read(false, 1),
        "showing the window reads immediately even if the epoch already moved"
    );
    assert!(
        !poller.should_read(false, 1),
        "the resume read happens once"
    );
    assert!(
        poller.should_read(false, 2),
        "a manual refresh or an auto-refresh tick reads once"
    );
}

#[test]
fn a_missing_fault_record_is_the_empty_state_not_an_empty_table() {
    let dir = TempDir::new("faults-empty");
    let history = read_fault_history(&dir.path().join("upstream-faults.json"));
    assert_eq!(history.status, "当前无上游故障");
    assert_eq!(history.tone, Tone::Good);
    assert_eq!(history.check, "尚无上游核验");
    assert!(history.active.is_none());
    assert!(history.history.is_empty());
}

#[test]
fn an_active_fault_shows_the_reason_failure_count_and_next_check() {
    let dir = TempDir::new("faults-active");
    let path = dir.path().join("upstream-faults.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "active": {
                "id": "fault-1",
                "started_epoch": 1_700_000_000.0,
                "last_epoch": 1_700_000_060.0,
                "source": "background_probe",
                "failures": 2,
                "classification": "upstream_5xx",
                "upstream_status": 503,
                "summary": "no healthy upstream",
            },
            "history": [],
            "last_check": {
                "epoch": 1_700_000_060.0,
                "source": "background_probe",
                "result": "upstream_5xx",
                "upstream_status": 503,
            },
            "next_check_epoch": 1_700_000_120.0,
        }))
        .expect("record json"),
    )
    .expect("write record");

    let history = read_fault_history(&path);
    let health = gateway_health(
        json!({"state":"valid"}),
        json!({"state":"ok","upstream_status":200}),
    );
    let mut overview = read(Ok(health.clone()));
    history.apply_to(&mut overview, &health);
    assert_eq!(overview.upstream.value, "服务异常");
    assert_eq!(overview.upstream.tone, Tone::Bad);
    assert_eq!(overview.upstream.detail, "HTTP 503 · 失败 2 次");
    assert_eq!(overview.auth.value, "已登录");
    assert_eq!(history.status, "当前有上游故障");
    assert_eq!(history.tone, Tone::Bad);
    let active = history.active.expect("active fault");
    assert!(active.title.contains("上游 5xx"), "{:?}", active.title);
    assert!(active.detail.contains("HTTP 503"), "{:?}", active.detail);
    assert!(
        active.detail.contains("no healthy upstream"),
        "{:?}",
        active.detail
    );
    assert!(active.detail.contains("失败 2 次"), "{:?}", active.detail);
    assert!(active.detail.contains("尚未恢复"), "{:?}", active.detail);
    assert!(active.evidence.is_empty());
    assert!(history.check.contains("最近核验"), "{:?}", history.check);
    assert!(history.check.contains("下次复查"), "{:?}", history.check);
    assert!(history.history.is_empty());
}

#[test]
fn recovered_fault_history_keeps_its_recovery_evidence() {
    let dir = TempDir::new("faults-history");
    let path = dir.path().join("upstream-faults.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "active": Value::Null,
            "history": [{
                "id": "fault-0",
                "started_epoch": 1_699_999_900.0,
                "last_epoch": 1_699_999_905.0,
                "source": "business_request",
                "failures": 1,
                "classification": "timeout",
                "upstream_status": Value::Null,
                "summary": Value::Null,
                "recovered_epoch": 1_699_999_910.0,
                "recovery_source": "business_request",
                "recovery_status": 200,
                "recovery_detail": "chat_completion",
            }],
            "last_check": {
                "epoch": 1_699_999_910.0,
                "source": "business_request",
                "result": "valid",
                "upstream_status": 200,
            },
            "next_check_epoch": Value::Null,
        }))
        .expect("record json"),
    )
    .expect("write record");

    let history = read_fault_history(&path);
    assert_eq!(history.status, "当前无上游故障");
    assert!(history.active.is_none());
    for (epoch, recovered) in [(1_699_999_905, true), (1_699_999_920, false)] {
        let health = gateway_health(
            json!({"state":"valid"}),
            json!({"state":"ok","upstream_status":503,"checked_epoch":epoch}),
        );
        let mut overview = read(Ok(health.clone()));
        history.apply_to(&mut overview, &health);
        assert_eq!(overview.upstream.value.starts_with("已恢复 "), recovered);
        assert_eq!(overview.upstream.tone == Tone::Good, recovered);
    }
    assert_eq!(history.history.len(), 1);
    let row = &history.history[0];
    assert!(row.title.contains("已恢复"), "{:?}", row.title);
    assert!(row.title.contains("超时"), "{:?}", row.title);
    assert!(row.detail.contains("失败 1 次"), "{:?}", row.detail);
    assert!(
        row.detail.contains("恢复于") || row.detail.contains(" – "),
        "{:?}",
        row.detail
    );
    assert!(row.evidence.contains("恢复证据"), "{:?}", row.evidence);
    assert!(row.evidence.contains("业务请求"), "{:?}", row.evidence);
    assert!(row.evidence.contains("HTTP 200"), "{:?}", row.evidence);
    assert!(
        row.evidence.contains("chat_completion"),
        "{:?}",
        row.evidence
    );
}

#[test]
fn an_unreadable_fault_record_keeps_its_reason_and_never_claims_no_fault() {
    let dir = TempDir::new("faults-unreadable");
    let path = dir.path().join("upstream-faults.json");
    std::fs::write(&path, [0xff, 0xfe, 0x00]).expect("write unreadable record");
    let history = read_fault_history(&path);
    assert!(
        history.status.contains("读取上游故障记录失败"),
        "{:?}",
        history.status
    );
    assert_ne!(history.status, "当前无上游故障");
    assert_eq!(history.tone, Tone::Bad);
    assert!(history.active.is_none());
    assert!(history.history.is_empty());
    assert!(history.check.is_empty());

    let malformed = dir.path().join("malformed-upstream-faults.json");
    std::fs::write(&malformed, b"{not json").expect("write malformed record");
    let history = read_fault_history(&malformed);
    assert!(
        history.status.contains("不是有效 JSON"),
        "{:?}",
        history.status
    );
    assert_ne!(history.status, "当前无上游故障");
    assert_eq!(history.tone, Tone::Bad);

    let wrong_shape = dir.path().join("wrong-shape-upstream-faults.json");
    std::fs::write(&wrong_shape, b"[]").expect("write wrong shape record");
    let history = read_fault_history(&wrong_shape);
    assert!(history.status.contains("格式无效"), "{:?}", history.status);
    assert_ne!(history.status, "当前无上游故障");
    assert_eq!(history.tone, Tone::Bad);
}
