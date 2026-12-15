//! 隔离上游用信号控制首条请求结束，检查排队期间的可观察状态。
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use um_gateway::{config::DesktopLimits, GatewayConfig, GatewayServer, Role};

const JSON: &str =
    r#"{"model":"fixture","messages":[{"role":"user","content":"x"}],"stream":false}"#;

fn post(addr: std::net::SocketAddr) -> TcpStream {
    let mut client = TcpStream::connect(addr).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    write!(client,"POST /v1/chat/completions HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{JSON}",JSON.len()).unwrap();
    client
}
fn health(addr: std::net::SocketAddr) -> serde_json::Value {
    ureq::get(&format!("http://{addr}/health"))
        .timeout(Duration::from_secs(2))
        .call()
        .unwrap()
        .into_json::<serde_json::Value>()
        .unwrap()["activity"]
        .clone()
}
fn wait_for(mut f: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(4);
    while !f() {
        assert!(Instant::now() < until, "等待测试网关事件超时");
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn desktop_queue_rejects_excess_and_releases_disconnected_waiters() {
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("control");
    um_desktop::gateway::ensure_control_token(&token).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = listener.local_addr().unwrap();
    let release = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let (done, count) = (release.clone(), calls.clone());
    let worker = std::thread::spawn(move || {
        for conn in listener.incoming().take(3) {
            let mut socket = conn.unwrap();
            let count = count.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                socket
                    .set_read_timeout(Some(Duration::from_secs(4)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse::<usize>().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; len]).unwrap();
                let body = if first.starts_with("POST ") {
                    if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        wait_for(|| done.load(Ordering::SeqCst));
                    }
                    r#"{"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#
                } else {
                    "{}"
                };
                let _=write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            });
        }
    });
    let gateway = GatewayServer::start(GatewayConfig {
        candidate: true,
        desktop_instance: true,
        role: Role::Local,
        control_token_file: Some(token),
        upstream_token: "fixture".into(),
        upstream_base_url: format!("http://{upstream}"),
        desktop_limits: Some(DesktopLimits {
            concurrency: 1,
            queue: 1,
            ..Default::default()
        }),
        ..Default::default()
    })
    .unwrap();
    let addr = gateway.addr();
    let mut first = post(addr);
    wait_for(|| calls.load(Ordering::SeqCst) == 1);
    let waiting = post(addr);
    wait_for(|| health(addr)["queued"] == 1);
    assert_eq!(health(addr)["in_flight"], 1);
    let mut rejected = String::new();
    post(addr).read_to_string(&mut rejected).unwrap();
    assert!(rejected.contains("desktop_queue_full"), "{rejected}");
    drop(waiting);
    wait_for(|| health(addr)["queued"] == 0);
    let mut last = post(addr);
    wait_for(|| health(addr)["queued"] == 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    release.store(true, Ordering::SeqCst);
    for stream in [&mut first, &mut last] {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 200"), "{line}");
        let mut length = None;
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = Some(n.trim().parse::<usize>().unwrap());
            }
        }
        let mut bytes = vec![0; length.unwrap()];
        reader.read_exact(&mut bytes).unwrap();
        let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(response["choices"][0]["message"]["content"], "ok");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    wait_for(|| health(addr)["in_flight"] == 0);
    worker.join().unwrap();
}
