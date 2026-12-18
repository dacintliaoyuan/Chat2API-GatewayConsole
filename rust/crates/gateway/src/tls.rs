//! TLS transport for the configured upstream.
//!
//! The production upstream (`https://chat.genai.um.edu.mo`) is HTTPS, so the
//! gateway and the credential probe terminate TLS themselves. The root store is
//! the Mozilla set compiled into `webpki-root-certs`; no system trust store,
//! environment variable or operator file is consulted.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Once, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// One TLS stream over the already-connected TCP socket.
pub type TlsStream = StreamOwned<ClientConnection, TcpStream>;

fn config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            static INSTALL_PROVIDER: Once = Once::new();
            INSTALL_PROVIDER.call_once(|| {
                let _ = rustls::crypto::ring::default_provider().install_default();
            });
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(
                webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned(),
            );
            Arc::new(
                ClientConfig::builder()
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        })
        .clone()
}

/// Wrap a connected TCP socket in a TLS client session for `host`.
pub fn wrap(stream: TcpStream, host: &str) -> io::Result<TlsStream> {
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid TLS host"))?;
    let connection = ClientConnection::new(config(), server_name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "TLS setup failed"))?;
    Ok(StreamOwned::new(connection, stream))
}

/// A boxed upstream transport: plain TCP or TLS over TCP.
pub trait UpstreamIo: Read + Write + Send {
    fn set_nonblocking(&self, enabled: bool) -> io::Result<()>;
    fn read_timeout(&self) -> io::Result<Option<Duration>>;
    fn wait_readable(&self, timeout: Duration) -> io::Result<()>;
}

impl UpstreamIo for TcpStream {
    fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        TcpStream::set_nonblocking(self, enabled)
    }

    fn read_timeout(&self) -> io::Result<Option<Duration>> {
        TcpStream::read_timeout(self)
    }

    fn wait_readable(&self, timeout: Duration) -> io::Result<()> {
        wait_tcp_readable(self, timeout)
    }
}

impl UpstreamIo for TlsStream {
    fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.sock.set_nonblocking(enabled)
    }

    fn read_timeout(&self) -> io::Result<Option<Duration>> {
        self.sock.read_timeout()
    }

    fn wait_readable(&self, timeout: Duration) -> io::Result<()> {
        wait_tcp_readable(&self.sock, timeout)
    }
}

pub(crate) fn wait_tcp_readable(stream: &TcpStream, timeout: Duration) -> io::Result<()> {
    poll_tcp_readiness(stream, timeout).map(|_| ())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TcpReadiness {
    pub(crate) peer_half_closed: bool,
}

#[cfg(windows)]
pub(crate) fn poll_tcp_readiness(
    stream: &TcpStream,
    timeout: Duration,
) -> io::Result<TcpReadiness> {
    use std::os::windows::io::AsRawSocket;

    #[repr(C)]
    struct PollFd {
        socket: usize,
        events: i16,
        revents: i16,
    }

    const POLLERR: i16 = 0x0001;
    const POLLHUP: i16 = 0x0002;
    const POLLNVAL: i16 = 0x0004;
    const POLLRDNORM: i16 = 0x0100;

    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAPoll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
    }

    let mut poll = PollFd {
        socket: stream.as_raw_socket() as usize,
        events: POLLRDNORM,
        revents: 0,
    };
    let milliseconds = poll_timeout_milliseconds(timeout);
    // SAFETY: `poll` points to one initialized WSAPOLLFD for this call. The
    // socket remains owned by the caller and cannot be closed concurrently.
    let ready = unsafe { WSAPoll(&mut poll, 1, milliseconds) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    if ready == 0 {
        return Err(io::Error::from(io::ErrorKind::TimedOut));
    }
    let readable = poll.revents & POLLRDNORM != 0;
    let peer_half_closed = poll.revents & POLLHUP != 0;
    let socket_error = poll.revents & (POLLERR | POLLNVAL) != 0;
    if !readable && !peer_half_closed && !socket_error {
        return Err(io::Error::from(io::ErrorKind::WouldBlock));
    }
    Ok(TcpReadiness { peer_half_closed })
}

#[cfg(unix)]
pub(crate) fn poll_tcp_readiness(
    stream: &TcpStream,
    timeout: Duration,
) -> io::Result<TcpReadiness> {
    use std::os::unix::io::AsRawFd;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    let events = libc::POLLIN | libc::POLLRDHUP;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let events = libc::POLLIN;
    let mut poll = libc::pollfd {
        fd: stream.as_raw_fd(),
        events,
        revents: 0,
    };
    let milliseconds = poll_timeout_milliseconds(timeout);
    // SAFETY: `poll` points to one initialized pollfd for this call. The socket
    // descriptor remains owned by the caller for the duration of `poll`.
    let ready = unsafe { libc::poll(&mut poll, 1, milliseconds) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    if ready == 0 {
        return Err(io::Error::from(io::ErrorKind::TimedOut));
    }
    let readable = poll.revents & libc::POLLIN != 0;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let peer_half_closed = poll.revents & (libc::POLLHUP | libc::POLLRDHUP) != 0;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let peer_half_closed = poll.revents & libc::POLLHUP != 0;
    let socket_error = poll.revents & (libc::POLLERR | libc::POLLNVAL) != 0;
    if !readable && !peer_half_closed && !socket_error {
        return Err(io::Error::from(io::ErrorKind::WouldBlock));
    }
    Ok(TcpReadiness { peer_half_closed })
}

fn poll_timeout_milliseconds(timeout: Duration) -> i32 {
    let milliseconds = timeout.as_millis();
    let milliseconds = if timeout.is_zero() {
        0
    } else {
        milliseconds.max(1)
    };
    milliseconds.min(i32::MAX as u128) as i32
}

/// One upstream byte stream behind the transport seam.
pub type UpstreamStream = Box<dyn UpstreamIo>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn poll_timeout_preserves_zero_and_rounds_positive_submilliseconds() {
        assert_eq!(poll_timeout_milliseconds(Duration::ZERO), 0);
        assert_eq!(poll_timeout_milliseconds(Duration::from_nanos(1)), 1);
        assert_eq!(poll_timeout_milliseconds(Duration::from_micros(999)), 1);
        assert_eq!(poll_timeout_milliseconds(Duration::from_millis(17)), 17);
    }

    #[test]
    fn zero_poll_reports_readiness_without_consuming_tcp_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();

        assert_eq!(
            wait_tcp_readable(&stream, Duration::ZERO)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        client.write_all(b"x").unwrap();
        wait_tcp_readable(&stream, Duration::from_secs(1)).unwrap();
        wait_tcp_readable(&stream, Duration::ZERO).unwrap();

        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [b'x']);
    }

    #[test]
    fn positive_poll_waits_for_tcp_readiness() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let started = Instant::now();
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            client.write_all(b"x").unwrap();
        });

        wait_tcp_readable(&stream, Duration::from_secs(1)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(10));
        writer.join().unwrap();

        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [b'x']);
    }

    #[test]
    fn the_compiled_root_store_is_not_empty() {
        let mut roots = RootCertStore::empty();
        let (added, ignored) = roots
            .add_parsable_certificates(webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().cloned());
        assert!(added > 100, "added={added} ignored={ignored}");
    }

    #[test]
    #[ignore = "reaches the real production upstream"]
    fn the_real_upstream_completes_a_tls_handshake() {
        let stream = TcpStream::connect("chat.genai.um.edu.mo:443").expect("tcp");
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(10)));
        let mut tls = wrap(stream, "chat.genai.um.edu.mo").expect("tls wrap");
        tls.write_all(
            b"GET /api/models HTTP/1.1\r\nHost: chat.genai.um.edu.mo\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        )
        .expect("write");
        tls.flush().expect("flush");
        println!(
            "after flush handshaking={} peer_certs={}",
            tls.conn.is_handshaking(),
            tls.conn
                .peer_certificates()
                .map(|certs| certs.len())
                .unwrap_or(0)
        );
        let mut buf = [0u8; 128];
        let read = tls.read(&mut buf).expect("read");
        let head = String::from_utf8_lossy(&buf[..read]).to_string();
        assert!(head.starts_with("HTTP/1.1"), "{head}");
    }
}
