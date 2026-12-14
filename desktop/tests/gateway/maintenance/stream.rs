//! Run with UM_DESKTOP_REAL_GATEWAY pointing to an isolated test binary.
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Instant;

struct Gateway(Child);
impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn reply(mut stream: TcpStream, release: Arc<Mutex<mpsc::Receiver<()>>>) {
    let mut input = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    input.read_line(&mut first).unwrap();
    let mut size = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap() == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(len) = line.to_lowercase().strip_prefix("content-length:") {
            size = len.trim().parse::<usize>().unwrap();
        }
    }
    let mut body = vec![0; size];
    input.read_exact(&mut body).unwrap();
    let (kind, text) = if first.starts_with("GET ") {
        ("application/json", r#"{"object":"list","data":[]}"#)
    } else if serde_json::from_slice::<serde_json::Value>(&body).unwrap()["stream"] == true {
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"first-token\"}},\"finish_reason\":null}}]}}\n\n").unwrap();
        if release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(30))
            .is_ok()
        {
            let _ = write!(stream, "data: {{\"choices\":[{{\"delta\":{{\"content\":\"last-token\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n");
        }
        return;
    } else {
        (
            "application/json",
            r#"{"id":"chatcmpl-fixture","object":"chat.completion","model":"fixture","choices":[{"index":0,"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]}"#,
        )
    };
    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
}

#[gpui_kit::test]
#[ignore = "requires UM_DESKTOP_REAL_GATEWAY=<built um-gateway path>"]
fn maintenance_real_sse_cancel_resumes_then_stop_waits_for_final_token(cx: &mut TestAppContext) {
    let dir = TempDir::new("maintenance-sse");
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().unwrap();
    ensure_control_token(&paths.control_token).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = upstream.local_addr().unwrap();
    let (send, recv) = mpsc::channel();
    let release = Arc::new(Mutex::new(recv));
    std::thread::spawn(move || {
        for conn in upstream.incoming() {
            let Ok(stream) = conn else { break };
            if send_closed(&stream) {
                break;
            }
            let release = release.clone();
            std::thread::spawn(move || reply(stream, release));
        }
    });
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cmd = Command::new(std::env::var_os("UM_DESKTOP_REAL_GATEWAY").unwrap());
    cmd.args(["--mode", "production", "--desktop-instance", "--no-browser"])
        .args([
            "--port",
            &port.to_string(),
            "--upstream-base-url",
            &format!("http://{addr}"),
        ])
        .arg("--control-token-file")
        .arg(&paths.control_token)
        .env_remove("CHAT2API_UPSTREAM_TOKEN")
        .env_remove("CHAT2API_UM_ACCOUNT")
        .env_remove("CHAT2API_UM_PASSWORD")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut gateway = Gateway(cmd.spawn().unwrap());
    let base = paths.base_url(port);
    let http = Arc::new(HttpGateway::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    while http.health(&base).is_err() {
        assert!(gateway.0.try_wait().unwrap().is_none(), "测试网关提前退出");
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
    let mut supervisor = GatewaySupervisor::new(
        port,
        paths,
        Ok(GatewayProgram::plain("unused.exe")),
        http,
        Box::new(SystemLauncher),
        Box::new(ThreadSleeper),
    );
    assert_eq!(
        supervisor.start_or_attach().state,
        GatewayState::Running {
            ownership: Ownership::Attached
        }
    );
    let (mut window, _) = open(cx, supervisor);
    let post = |stream: bool| {
        ureq::post(&format!("{base}/v1/chat/completions"))
        .timeout(Duration::from_secs(10))
        .send_json(serde_json::json!({"model":"fixture","messages":[{"role":"user","content":"hi"}],"stream":stream}))
    };
    let mut input = BufReader::new(post(true).unwrap().into_reader());
    let mut head = String::new();
    while !head.contains("first-token") {
        assert!(input.read_line(&mut head).unwrap() > 0, "{head}");
    }
    click(&mut window, "overview-maintenance-toggle-button");
    for cancel in [true, false] {
        click(&mut window, "overview-maintenance-action-3-button");
        click(&mut window, "overview-maintenance-confirm-3-button");
        click(&mut window, "maintenance-apply");
        assert!(label(&mut window, "maintenance-progress").contains("1 个"));
        assert!(matches!(post(false), Err(ureq::Error::Status(503, _))));
        if cancel {
            click(&mut window, "maintenance-cancel");
            window.cx.executor().advance_clock(Duration::from_secs(1));
            render(&mut window);
            assert_eq!(post(false).unwrap().status(), 200);
        }
    }
    send.send(()).unwrap();
    let mut tail = String::new();
    input.read_to_string(&mut tail).unwrap();
    assert!(
        tail.contains("last-token") && tail.contains("[DONE]"),
        "{tail}"
    );
    window.cx.executor().advance_clock(Duration::from_secs(1));
    render(&mut window);
    assert!(TcpStream::connect(format!("127.0.0.1:{port}")).is_err());
    assert!(gateway.0.wait().unwrap().success());
    let _ = TcpStream::connect(addr);
}

fn send_closed(stream: &TcpStream) -> bool {
    let mut byte = [0];
    matches!(stream.peek(&mut byte), Ok(0))
}
