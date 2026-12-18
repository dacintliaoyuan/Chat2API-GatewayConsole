//! 仅在更新请求中持有用于取消的套接字，绝不影响本地网关的连接。
use super::{CancellationToken, HttpResponse, TransportFailure, IO_TIMEOUT};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use ureq::{ReadWrite, TlsConnector};

#[derive(Default)]
pub(super) struct Sockets(Mutex<Vec<Weak<dyn ReadWrite>>>);

impl Sockets {
    pub(super) fn interrupt(&self) {
        let mut sockets = self.0.lock().unwrap_or_else(|err| err.into_inner());
        for stream in sockets.drain(..).filter_map(|s| s.upgrade()) {
            if let Some(socket) = stream.socket() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

pub(super) struct Connector {
    pub(super) cancel: CancellationToken,
    pub(super) expired: AtomicBool,
    pub(super) tls: Arc<ureq::rustls::ClientConfig>,
}

impl TlsConnector for Connector {
    fn connect(
        &self,
        dns_name: &str,
        io: Box<dyn ReadWrite>,
    ) -> Result<Box<dyn ReadWrite>, ureq::Error> {
        let io: Arc<dyn ReadWrite> = io.into();
        if io.socket().is_none() {
            return Err(io::Error::other("更新连接缺少套接字").into());
        }
        {
            let mut sockets = self
                .cancel
                .sockets
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.cancel.is_cancelled() || self.expired.load(Ordering::Acquire) {
                return Err(io::Error::other("已取消更新请求").into());
            }
            sockets.retain(|socket| socket.strong_count() > 0);
            sockets.push(Arc::downgrade(&io));
        }
        // 在握手之前注册，TLS 正文读取结束时随流一起释放。
        self.tls.connect(dns_name, Box::new(Active { io }))
    }
}

#[derive(Debug)]
struct Active {
    // ureq 交给 TLS 连接器的是明文 TCP 流。Windows 上复制的套接字可能
    // 在原连接读取期间返回 WSAENOTCONN，必须在同一套接字上读写、限时和取消。
    io: Arc<dyn ReadWrite>,
}

impl Active {
    fn stream(&self) -> io::Result<&TcpStream> {
        self.io
            .socket()
            .ok_or_else(|| io::Error::other("更新连接缺少套接字"))
    }
}

impl ReadWrite for Active {
    fn socket(&self) -> Option<&TcpStream> {
        self.io.socket()
    }
}

impl Read for Active {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        // ureq 的整次请求期限可能覆盖空闲读超时；保留两种限制中较短的。
        let mut socket = self.stream()?;
        if socket.read_timeout()?.is_none_or(|t| t > IO_TIMEOUT) {
            socket.set_read_timeout(Some(IO_TIMEOUT))?;
        }
        socket.read(bytes)
    }
}

impl Write for Active {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream()?.flush()
    }
}

// Windows 系统 DNS 查询不可由 ureq 打断。只允许两个尚未收到响应头的任务，
// 即使解析卡住，反复点击也不会持续增加线程。迟到的连接在握手前再次检查取消。
static WAITING: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Drop for Permit {
    fn drop(&mut self) {
        WAITING.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) fn before_headers(
    connector: &Connector,
    get: impl FnOnce() -> Result<HttpResponse, TransportFailure> + Send + 'static,
) -> Result<HttpResponse, TransportFailure> {
    let cancel = &connector.cancel;
    if connector.expired.load(Ordering::Acquire) {
        return Err(TransportFailure::Timeout);
    }
    if cancel.is_cancelled() {
        return Err(TransportFailure::Network);
    }
    let waiting = WAITING.fetch_add(1, Ordering::AcqRel);
    let permit = Permit;
    if waiting >= 2 {
        return Err(TransportFailure::Timeout);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("um2api-update-connect".into())
        .spawn(move || {
            let response = get();
            drop(permit);
            let _ = tx.send(response);
        })
        .map_err(|_| TransportFailure::Network)?;
    let started = Instant::now();
    loop {
        if cancel.is_cancelled() {
            return Err(TransportFailure::Network);
        }
        if started.elapsed() >= IO_TIMEOUT {
            connector.expired.store(true, Ordering::Release);
            cancel.sockets.interrupt();
            return Err(TransportFailure::Timeout);
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(TransportFailure::Network),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        }
    }
}
