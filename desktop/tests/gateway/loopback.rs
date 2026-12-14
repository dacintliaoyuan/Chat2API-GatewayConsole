//! Test-only production-mode processes must never probe the configured UM server.
use super::*;

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};

fn isolated_args(args: &[OsString], url: &str) -> Vec<OsString> {
    let mut args = args.to_vec();
    let index = args
        .iter()
        .position(|v| v == "--upstream-base-url")
        .unwrap();
    assert_eq!(args[index + 1], UPSTREAM_BASE_URL);
    args[index + 1] = url.into();
    args.push("--no-browser".into());
    args
}

pub(super) struct Launcher {
    addr: SocketAddr,
    done: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl Launcher {
    pub(super) fn new() -> Self {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = upstream.local_addr().unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let stop = done.clone();
        let server = std::thread::spawn(move || {
            for stream in upstream.incoming() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = BufReader::new(&stream);
                let mut header = Vec::new();
                while request.read_until(b'\n', &mut header).unwrap_or(0) != 0 {
                    if header.ends_with(b"\r\n\r\n") {
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
                        break;
                    }
                }
            }
        });
        Self {
            addr,
            done,
            server: Some(server),
        }
    }
}

impl ProcessLauncher for Launcher {
    fn spawn(
        &self,
        program: &GatewayProgram,
        args: &[OsString],
        envs: &[(OsString, OsString)],
        stderr_log: &Path,
    ) -> Result<Box<dyn ChildProcess>, String> {
        let args = isolated_args(args, &format!("http://{}", self.addr));
        SystemLauncher.spawn(program, &args, envs, stderr_log)
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        // Wake the listener so an idle upstream does not hold the fixture open.
        let _ = TcpStream::connect(self.addr);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

#[test]
fn real_process_arguments_use_only_the_fixture_and_disable_browser_login() {
    let dir = TempDir::new("gateway-real-args");
    let args = gateway_args(7999, &InstancePaths::under(dir.path()));
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", upstream.local_addr().unwrap());
    let args = isolated_args(&args, &url);
    assert!(!args.iter().any(|v| v == UPSTREAM_BASE_URL));
    assert!(args
        .windows(2)
        .any(|pair| pair[0] == "--upstream-base-url" && pair[1] == url.as_str()));
    assert!(args.iter().any(|v| v == "--no-browser"));
}
