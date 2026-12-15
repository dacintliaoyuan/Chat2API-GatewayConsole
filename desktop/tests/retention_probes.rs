//! Real loopback coverage for desktop context-probe retention synchronization.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;
use um_desktop::gateway::InstancePaths;
use um_desktop::retention::{RetentionCategory, RetentionConfig, RetentionStore};
use um_gateway::config::{GatewayConfig, Role};
use um_gateway::GatewayServer;

const CONTROL_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct FakeUpstream {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
}

impl FakeUpstream {
    fn start() -> Self {
        Self::start_with_delay(Duration::ZERO)
    }

    fn start_with_delay(delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake upstream");
        let addr = listener.local_addr().expect("fake upstream address");
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        thread::spawn(move || {
            for stream in listener.incoming() {
                if thread_stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    break;
                };
                let _ = read_request(&mut stream);
                thread::sleep(delay);
                let body = json!({
                    "error": {
                        "message": "maximum context length exceeded"
                    }
                })
                .to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        });
        Self { addr, stop }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("request timeout");
    let mut request = Vec::new();
    let mut buffer = [0_u8; 1024];
    let header_end = loop {
        let read = stream.read(&mut buffer).expect("read request");
        assert!(read > 0, "request ended before headers");
        request.extend_from_slice(&buffer[..read]);
        if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let head = String::from_utf8_lossy(&request[..header_end]);
    let length = head
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while request.len() < header_end + length {
        let read = stream.read(&mut buffer).expect("read request body");
        assert!(read > 0, "request ended before body");
        request.extend_from_slice(&buffer[..read]);
    }
    request
}

fn admin_get(gateway: &um_gateway::ServerHandle, path: &str) -> Value {
    let url = format!("http://{}{}", gateway.addr(), path);
    ureq::get(&url)
        .set("X-Admin-Control", CONTROL_TOKEN)
        .call()
        .expect("admin GET")
        .into_json()
        .expect("admin GET JSON")
}

fn admin_post(gateway: &um_gateway::ServerHandle, path: &str, body: Value) -> Value {
    let url = format!("http://{}{}", gateway.addr(), path);
    ureq::post(&url)
        .set("X-Admin-Control", CONTROL_TOKEN)
        .send_json(body)
        .expect("admin POST")
        .into_json()
        .expect("admin POST JSON")
}

fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(predicate(), "condition did not settle before the timeout");
}

fn write(path: &std::path::Path, value: &Value) {
    std::fs::create_dir_all(path.parent().expect("fixture parent")).expect("fixture dir");
    std::fs::write(path, format!("{value}\n")).expect("fixture write");
}

fn timestamp(text: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(text)
        .expect("fixture timestamp")
        .timestamp_millis()
}

#[test]
fn desktop_probe_state_resyncs_after_retention_cleanup_and_detects_read_failure() {
    let temp = TempDir::new().expect("tempdir");
    let paths = InstancePaths::under(temp.path());
    paths.ensure_dirs().expect("instance paths");
    let probe_path = paths.instance_dir.join("model-context-probes.json");
    let old = json!({
        "version": 1,
        "records": {
            "removed-model": {
                "status": "failed",
                "observed_floor": null,
                "observed_ceiling": 4000,
                "attempts": 1,
                "last_run": "2026-11-14T15:59:59Z",
                "last_success": null,
                "last_error": "ContextLimitRefused",
                "token_evidence": null,
                "history": []
            }
        }
    });
    write(&probe_path, &old);

    let upstream = FakeUpstream::start();
    let config = GatewayConfig {
        bind_host: "127.0.0.1".to_string(),
        bind_port: 0,
        role: Role::Local,
        upstream_base_url: upstream.url(),
        upstream_token: "fixture-upstream-token".to_string(),
        control_token_file: Some(paths.control_token.clone()),
        usage_log: Some(paths.usage_log.clone()),
        token_file: Some(paths.token.clone()),
        auth_state_file: Some(paths.auth_state.clone()),
        login_history_file: Some(paths.login_history.clone()),
        profile_dir: Some(paths.profile_dir.clone()),
        browser_disabled: true,
        desktop_instance: true,
        candidate: true,
        ..GatewayConfig::default()
    };
    assert_eq!(
        config.effective_model_probe_state_file().as_deref(),
        Some(probe_path.as_path()),
        "AdminState 与实际清理使用的 probe 路径必须一致"
    );
    std::fs::write(&paths.control_token, format!("{CONTROL_TOKEN}\n")).expect("control token");
    let gateway = GatewayServer::start(config).expect("start desktop gateway");

    let retention = RetentionStore::new(paths.clone());
    let now = timestamp("2026-12-15T12:00:00+08:00");
    let cleanup = retention
        .cleanup_at(
            now,
            &RetentionConfig {
                model_test_history_days: Some(30),
                ..RetentionConfig::default()
            },
            &[RetentionCategory::ModelTestHistory],
            false,
            false,
        )
        .expect("clean probe history");
    assert_eq!(cleanup.removed_records, 1);
    assert!(!std::fs::read_to_string(&probe_path)
        .expect("cleaned probe file")
        .contains("removed-model"));

    let before_start = admin_get(&gateway, "/admin/model-context/probes");
    let started = admin_post(
        &gateway,
        "/admin/model-context/probes",
        json!({"models": ["fixture-model"]}),
    );
    assert_eq!(started["status"], json!("started"), "{started}");
    wait_until(|| {
        let snapshot = admin_get(&gateway, "/admin/model-context/probes");
        snapshot["running"] == json!(false)
    });
    let after_start = admin_get(&gateway, "/admin/model-context/probes");
    let disk = std::fs::read_to_string(&probe_path).expect("probe state after next batch");

    assert!(
        !before_start.to_string().contains("removed-model"),
        "清理后快照回显了已删除记录：{before_start}"
    );
    assert!(
        !after_start.to_string().contains("removed-model"),
        "清理后的下一轮探测回显了已删除记录：{after_start}"
    );
    assert!(
        !disk.contains("removed-model"),
        "清理后的下一轮探测把已删除记录写回文件：{disk}"
    );

    std::fs::remove_file(&probe_path).expect("remove probe state for read failure");
    std::fs::create_dir(&probe_path).expect("make probe state unreadable");
    let failed = admin_get(&gateway, "/admin/model-context/probes");
    let state_error = failed["state_error"].as_str().unwrap_or_default();
    assert!(
        state_error.contains("probe_state") && state_error.contains("unreadable"),
        "probe 状态读取失败必须显式报告：{failed}"
    );
}

#[test]
fn running_probe_state_is_not_replaced_by_a_concurrent_file_change() {
    let temp = TempDir::new().expect("tempdir");
    let paths = InstancePaths::under(temp.path());
    paths.ensure_dirs().expect("instance paths");
    let probe_path = paths.instance_dir.join("model-context-probes.json");
    write(
        &probe_path,
        &json!({
            "version": 1,
            "records": {
                "loaded-model": {
                    "status": "failed",
                    "observed_floor": null,
                    "observed_ceiling": 4000,
                    "attempts": 1,
                    "last_run": "2026-12-14T15:59:59Z",
                    "last_success": null,
                    "last_error": "ContextLimitRefused",
                    "token_evidence": null,
                    "history": []
                }
            }
        }),
    );
    let upstream = FakeUpstream::start_with_delay(Duration::from_millis(750));
    let config = GatewayConfig {
        bind_host: "127.0.0.1".to_string(),
        bind_port: 0,
        role: Role::Local,
        upstream_base_url: upstream.url(),
        upstream_token: "fixture-upstream-token".to_string(),
        control_token_file: Some(paths.control_token.clone()),
        usage_log: Some(paths.usage_log.clone()),
        token_file: Some(paths.token.clone()),
        auth_state_file: Some(paths.auth_state.clone()),
        login_history_file: Some(paths.login_history.clone()),
        profile_dir: Some(paths.profile_dir.clone()),
        browser_disabled: true,
        desktop_instance: true,
        candidate: true,
        ..GatewayConfig::default()
    };
    std::fs::write(&paths.control_token, format!("{CONTROL_TOKEN}\n")).expect("control token");
    let gateway = GatewayServer::start(config).expect("start desktop gateway");
    let started = admin_post(
        &gateway,
        "/admin/model-context/probes",
        json!({"models": ["fixture-model"]}),
    );
    assert_eq!(started["status"], json!("started"), "{started}");

    write(
        &probe_path,
        &json!({
            "version": 1,
            "records": {
                "external-model": {
                    "status": "failed",
                    "observed_floor": null,
                    "observed_ceiling": 4000,
                    "attempts": 1,
                    "last_run": "2026-12-14T15:59:59Z",
                    "last_success": null,
                    "last_error": "ContextLimitRefused",
                    "token_evidence": null,
                    "history": []
                }
            }
        }),
    );
    let during = admin_get(&gateway, "/admin/model-context/probes");
    assert_eq!(during["running"], json!(true), "{during}");
    assert!(
        !during.to_string().contains("external-model"),
        "运行中的探测被并发文件变化覆盖：{during}"
    );
    let fixture = during["records"]
        .as_array()
        .expect("records")
        .iter()
        .find(|record| record["model_id"] == json!("fixture-model"))
        .cloned()
        .expect("running fixture record");
    assert!(
        matches!(fixture["status"].as_str(), Some("pending" | "running")),
        "{fixture}"
    );
    wait_until(|| {
        let snapshot = admin_get(&gateway, "/admin/model-context/probes");
        snapshot["running"] == json!(false)
    });
}
