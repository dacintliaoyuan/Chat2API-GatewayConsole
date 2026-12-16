//! Upstream HTTP client for the shared Chat forwarding path.
//!
//! The client speaks the same loopback HTTP/1.1 shape as Python
//! `chat2api.Proxy.call` (`POST /api/chat/completions` with the stored
//! bearer), decodes `Content-Length`, chunked and close-delimited bodies, and
//! exposes a cancellable SSE line producer. The producer reads the upstream one
//! byte at a time, checks cancellation on every byte, closes the upstream socket
//! in its own `finally`, and publishes one terminal outcome.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::{
    parse_upstream_base_url, upstream_host_header, upstream_uses_tls,
};
use crate::tls::{self, UpstreamStream};

/// Largest response head accepted from the upstream.
pub const MAX_UPSTREAM_HEADER_BYTES: usize = 64 * 1024;
/// Largest non-stream body read into memory.
pub const MAX_UPSTREAM_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Largest not-yet-complete SSE line held by the producer.
pub const MAX_UPSTREAM_LINE_BYTES: usize = 1024 * 1024;
/// Largest upstream error-body prefix used for classification and diagnostics.
pub const MAX_UPSTREAM_ERROR_TEXT: usize = 2048;
/// Backpressure bound of the SSE producer/consumer queue.
pub const UPSTREAM_QUEUE_MAX: usize = 256;
/// Connect/write cap of one upstream request, like Python's 15 second setup cap.
pub const UPSTREAM_SETUP_TIMEOUT: Duration = Duration::from_secs(15);
/// Non-stream body read cap, like Python's 600 second non-stream read cap.
pub const NONSTREAM_READ_TIMEOUT: Duration = Duration::from_secs(600);
/// Maximum kernel wait for a nonblocking upstream read to become ready.
const STREAM_READ_WAIT: Duration = Duration::from_millis(100);

/// Why an upstream request could not produce a usable response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamFailure {
    Timeout,
    ConnectionError,
    Protocol,
}

impl UpstreamFailure {
    pub fn name(self) -> &'static str {
        match self {
            Self::Timeout => "Timeout",
            Self::ConnectionError => "ConnectionError",
            Self::Protocol => "ProtocolError",
        }
    }
}

/// One upstream HTTP response with its body stream.
pub struct UpstreamResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: UpstreamBody,
    error_text: Option<Result<String, UpstreamFailure>>,
}

impl UpstreamResponse {
    /// Read the bounded error-body prefix used for retry classification and
    /// `detail.upstream_message`. A read failure yields an empty string, exactly
    /// like the pre-#61 final-error path.
    pub fn read_error_text(&mut self) -> String {
        self.error_text
            .take()
            .unwrap_or_else(|| self.read_error_prefix())
            .unwrap_or_default()
    }

    /// Capture the same error text the retry classifier needs without another read.
    pub(crate) fn capture_error_text(&mut self) -> Result<&str, UpstreamFailure> {
        let text = self.read_error_prefix();
        self.error_text.insert(text).as_deref().map_err(|error| *error)
    }

    /// The compatibility branch previously discarded this response unread.
    /// Read only immediately available bytes so diagnostics cannot wait on it.
    pub(crate) fn read_discarded_error_text(&mut self) -> Result<String, UpstreamFailure> {
        self.body
            .stream
            .set_nonblocking(true)
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        self.read_error_prefix()
    }

    fn read_error_prefix(&mut self) -> Result<String, UpstreamFailure> {
        self.body
            .read_prefix(MAX_UPSTREAM_ERROR_TEXT)
            .map(|raw| String::from_utf8_lossy(&raw).into_owned())
    }
}

/// Accept only the existing opaque UM ID formats. Arbitrary response header
/// text, including values unfolded from multiple lines, stays out of the log.
pub(crate) fn safe_upstream_request_id(headers: &HashMap<String, String>) -> Option<&str> {
    let id = headers.get("x-request-id")?;
    let bytes = id.as_bytes();
    let is_uuid = bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        });
    (is_uuid || (bytes.len() == 32 && bytes.iter().all(u8::is_ascii_hexdigit))).then_some(id)
}

/// The decoded body of one upstream response.
pub struct UpstreamBody {
    stream: UpstreamStream,
    buffered: Vec<u8>,
    buffered_index: usize,
    framing: Framing,
    has_framed_end: bool,
    uses_tls: bool,
    end: BodyEndEvidence,
    cancel: Option<Arc<AtomicBool>>,
    silence_timeout: Option<Duration>,
}

/// Observations at the HTTP and transport boundaries. A consumer can stop
/// at a terminal SSE event before either boundary has been read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BodyEndEvidence {
    pub http_body: &'static str,
    pub transport_end: &'static str,
}

impl Default for BodyEndEvidence {
    fn default() -> Self {
        Self {
            http_body: "unknown",
            transport_end: "unknown",
        }
    }
}

enum Framing {
    Identity { remaining: Option<u64> },
    Chunked(ChunkState),
}

enum ChunkState {
    Size,
    Data(u64),
    DataCrlf,
    Trailer,
}

enum BodyStep {
    Byte(u8),
    Eof,
    Complete,
    Continue,
    Error(UpstreamFailure),
}

impl UpstreamBody {
    /// Read one decoded body byte. End observations are tracked separately
    /// from the existing EOF/error contract.
    pub fn read_byte(&mut self) -> Result<Option<u8>, UpstreamFailure> {
        if self.buffered_index < self.buffered.len() {
            let byte = self.buffered[self.buffered_index];
            self.buffered_index += 1;
            return Ok(Some(byte));
        }
        self.buffered.clear();
        self.buffered_index = 0;
        loop {
            let mut framing =
                std::mem::replace(&mut self.framing, Framing::Identity { remaining: None });
            let step = match &mut framing {
                Framing::Identity { remaining } => {
                    if *remaining == Some(0) {
                        BodyStep::Complete
                    } else {
                        match self.read_raw_byte()? {
                            Some(byte) => {
                                if let Some(value) = remaining {
                                    *value -= 1;
                                }
                                BodyStep::Byte(byte)
                            }
                            None => BodyStep::Eof,
                        }
                    }
                }
                Framing::Chunked(state) => match state {
                    ChunkState::Size => match self.read_raw_line()? {
                        None => BodyStep::Eof,
                        Some(line) => {
                            let size_text =
                                line.split(|byte| *byte == b';').next().unwrap_or(&line);
                            let size_text = std::str::from_utf8(size_text)
                                .map_err(|_| UpstreamFailure::Protocol)?
                                .trim();
                            let size = u64::from_str_radix(size_text, 16)
                                .map_err(|_| UpstreamFailure::Protocol)?;
                            if size == 0 {
                                *state = ChunkState::Trailer;
                            } else {
                                *state = ChunkState::Data(size);
                            }
                            BodyStep::Continue
                        }
                    },
                    ChunkState::Data(remaining) => {
                        if *remaining == 0 {
                            *state = ChunkState::DataCrlf;
                            BodyStep::Continue
                        } else {
                            match self.read_raw_byte()? {
                                Some(byte) => {
                                    *remaining -= 1;
                                    BodyStep::Byte(byte)
                                }
                                None => BodyStep::Error(UpstreamFailure::Protocol),
                            }
                        }
                    }
                    ChunkState::DataCrlf => {
                        let Some(carriage) = self.read_raw_byte()? else {
                            return Err(UpstreamFailure::Protocol);
                        };
                        let Some(newline) = self.read_raw_byte()? else {
                            return Err(UpstreamFailure::Protocol);
                        };
                        if carriage != b'\r' || newline != b'\n' {
                            return Err(UpstreamFailure::Protocol);
                        }
                        *state = ChunkState::Size;
                        BodyStep::Continue
                    }
                    ChunkState::Trailer => match self.read_raw_line()? {
                        None => BodyStep::Eof,
                        Some(line) if line.is_empty() => BodyStep::Complete,
                        Some(_) => BodyStep::Continue,
                    },
                },
            };
            self.framing = framing;
            match step {
                BodyStep::Byte(byte) => return Ok(Some(byte)),
                BodyStep::Eof => return Ok(None),
                BodyStep::Complete => {
                    self.end.http_body = "complete";
                    return Ok(None);
                }
                BodyStep::Continue => continue,
                BodyStep::Error(error) => return Err(error),
            }
        }
    }

    /// Read a complete decoded body, bounded by the memory cap.
    pub fn read_all(&mut self) -> Result<Vec<u8>, UpstreamFailure> {
        let mut output = Vec::new();
        while let Some(byte) = self.read_byte()? {
            output.push(byte);
            if output.len() > MAX_UPSTREAM_BODY_BYTES {
                return Err(UpstreamFailure::Protocol);
            }
        }
        Ok(output)
    }

    /// Read at most `limit` decoded body bytes for an error detail.
    pub fn read_prefix(&mut self, limit: usize) -> Result<Vec<u8>, UpstreamFailure> {
        let mut output = Vec::new();
        while output.len() < limit {
            match self.read_byte()? {
                Some(byte) => output.push(byte),
                None => break,
            }
        }
        Ok(output)
    }

    fn read_raw_byte(&mut self) -> Result<Option<u8>, UpstreamFailure> {
        let mut byte = [0u8; 1];
        let mut wait_deadline = None;
        loop {
            if self
                .cancel
                .as_ref()
                .is_some_and(|cancel| cancel.load(Ordering::SeqCst))
            {
                return Ok(None);
            }
            match self.stream.read(&mut byte) {
                Ok(0) => {
                    self.note_transport_end(if self.uses_tls { "tls_eof" } else { "tcp_eof" });
                    return Ok(None);
                }
                Ok(_) => return Ok(Some(byte[0])),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // Keep EOF compatibility while recording that the transport
                // ended unexpectedly. HTTP completeness requires its own evidence.
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    self.note_transport_end(if self.uses_tls {
                        "tls_unexpected_eof"
                    } else {
                        "unexpected_eof"
                    });
                    return Ok(None);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    let Some(timeout) = self.silence_timeout else {
                        return Err(UpstreamFailure::Timeout);
                    };
                    if self.cancel.is_none() {
                        return Err(UpstreamFailure::Timeout);
                    }
                    let deadline = *wait_deadline
                        .get_or_insert_with(|| Instant::now() + timeout);
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(UpstreamFailure::Timeout);
                    }
                    match self.stream.wait_readable(left.min(STREAM_READ_WAIT)) {
                        Ok(()) => {}
                        Err(wait)
                            if wait.kind() == io::ErrorKind::TimedOut
                                || wait.kind() == io::ErrorKind::WouldBlock
                                || wait.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => return Err(UpstreamFailure::ConnectionError),
                    }
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    return Err(UpstreamFailure::Timeout);
                }
                Err(_) => return Err(UpstreamFailure::ConnectionError),
            }
        }
    }

    fn note_transport_end(&mut self, reason: &'static str) {
        self.end.transport_end = reason;
        if self.has_framed_end {
            self.end.http_body = "truncated";
        }
    }

    fn read_raw_line(&mut self) -> Result<Option<Vec<u8>>, UpstreamFailure> {
        let mut line = Vec::new();
        loop {
            let Some(byte) = self.read_raw_byte()? else {
                return Ok(if line.is_empty() { None } else { Some(line) });
            };
            if byte == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            line.push(byte);
            if line.len() > MAX_UPSTREAM_HEADER_BYTES {
                return Err(UpstreamFailure::Protocol);
            }
        }
    }
}

/// Connect to the first reachable resolved address.
///
/// A dual-stack name may list an IPv6 address first while this host has no
/// IPv6 route; like Python's requests, every resolved address is tried instead
/// of failing on the first one.
fn connect_first(
    addresses: Vec<std::net::SocketAddr>,
    timeout: Duration,
) -> Result<TcpStream, UpstreamFailure> {
    let mut last = UpstreamFailure::ConnectionError;
    for address in addresses {
        match TcpStream::connect_timeout(&address, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                last = UpstreamFailure::Timeout
            }
            Err(_) => {}
        }
    }
    Err(last)
}

pub(crate) enum PostError {
    Transport(UpstreamFailure),
    Admission(crate::chat::ChatResult),
}

impl From<UpstreamFailure> for PostError {
    fn from(failure: UpstreamFailure) -> Self {
        Self::Transport(failure)
    }
}

/// Forward one attempt using the current configured upstream credential.
pub(crate) fn post_compat(
    dispatch: &crate::server::ModelDispatch<'_>,
    path: &str,
    body: &[u8],
    streaming: bool,
    deadline: Instant,
    extra_headers: &[(String, String)],
) -> Result<(UpstreamResponse, crate::readonly::UpstreamCredential), PostError> {
    dispatch.begin_attempt();
    let config = dispatch.config();
    let (host, port) = parse_upstream_base_url(&config.upstream_base_url)
        .map_err(|_| UpstreamFailure::ConnectionError)?;
    let host_header = upstream_host_header(&config.upstream_base_url)
        .map_err(|_| UpstreamFailure::ConnectionError)?;
    let uses_tls = upstream_uses_tls(&config.upstream_base_url);
    let (mut upstream, credential, timing_socket) = loop {
        dispatch.wait(deadline).map_err(PostError::Admission)?;
        let credential = dispatch.upstream_credential();
        let addresses: Vec<std::net::SocketAddr> = format!("{host}:{port}")
            .to_socket_addrs()
            .map_err(|_| UpstreamFailure::ConnectionError)?
            .collect();
        if addresses.is_empty() {
            return Err(UpstreamFailure::ConnectionError.into());
        }
        let remaining = remaining(deadline);
        if remaining.is_zero() {
            return Err(UpstreamFailure::Timeout.into());
        }
        let setup_timeout = remaining.min(UPSTREAM_SETUP_TIMEOUT);
        let socket = connect_first(addresses, setup_timeout)?;
        let read_timeout = if streaming {
            remaining.min(config.socket_silence_timeout)
        } else {
            remaining.min(NONSTREAM_READ_TIMEOUT)
        };
        let _ = socket.set_read_timeout(Some(read_timeout.max(Duration::from_millis(1))));
        let _ = socket.set_write_timeout(Some(setup_timeout.max(Duration::from_millis(1))));
        let timing_socket=if streaming && config.desktop_limits.is_some() {
            Some(socket.try_clone().map_err(|_|UpstreamFailure::ConnectionError)?)
        } else {None};
        let mut upstream: UpstreamStream = if uses_tls {
            let mut tls =
                tls::wrap(socket, &host).map_err(|_| UpstreamFailure::ConnectionError)?;
            if dispatch.first_gated_send() {
                // rustls normally handshakes in write(). Finish setup first,
                // so a fault or cancellation during the handshake is still
                // observed before any model request bytes go to UM.
                let setup_deadline = deadline.min(Instant::now() + setup_timeout);
                while tls.conn.is_handshaking() {
                    let left = setup_deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(UpstreamFailure::ConnectionError.into());
                    }
                    let slice = Some(left.max(Duration::from_millis(1)));
                    let _ = tls.sock.set_read_timeout(slice);
                    let _ = tls.sock.set_write_timeout(slice);
                    tls.conn
                        .complete_io(&mut tls.sock)
                        .map_err(|_| UpstreamFailure::ConnectionError)?;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                let _ = tls.sock.set_read_timeout(Some(
                    read_timeout.min(left).max(Duration::from_millis(1)),
                ));
                let _ = tls.sock.set_write_timeout(Some(
                    setup_timeout.min(left).max(Duration::from_millis(1)),
                ));
            }
            Box::new(tls)
        } else {
            Box::new(socket)
        };
        let mut head = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_header}\r\n\
             Authorization: Bearer {}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n",
            credential.value,
            body.len()
        )
        .into_bytes();
        for (name, value) in extra_headers {
            head.extend_from_slice(name.as_bytes());
            head.extend_from_slice(b": ");
            head.extend_from_slice(value.as_bytes());
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"\r\n");
        if Instant::now() >= deadline {
            return Err(UpstreamFailure::Timeout.into());
        }
        if !dispatch.authorize_send().map_err(PostError::Admission)? {
            // A confirmed outage intervened while the socket was being set
            // up. Drop the unsent connection and keep the original deadline.
            continue;
        }
        if Instant::now() >= deadline {
            return Err(UpstreamFailure::Timeout.into());
        }
        upstream
            .write_all(&head)
            .and_then(|_| upstream.write_all(body))
            .and_then(|_| upstream.flush())
            .map_err(|_| UpstreamFailure::ConnectionError)?;
        dispatch.mark("sent");
        if dispatch.first_sent.get().is_none(){dispatch.first_sent.set(Some(Instant::now()));}
        break (upstream, credential, timing_socket);
    };
    let head_deadline = timing_socket.as_ref().map(|socket|(socket,dispatch.first_deadline(deadline)));
    let (status, headers, leftover) = read_head(&mut upstream,head_deadline)?;
    if let Some(socket)=timing_socket {
        let silence=config.socket_silence_timeout.min(remaining(deadline));
        socket.set_read_timeout(Some(silence.max(Duration::from_millis(1)))).map_err(|_|UpstreamFailure::ConnectionError)?;
    }
    let framing = framing_from_headers(&headers);
    let has_framed_end = !matches!(framing, Framing::Identity { remaining: None });
    Ok((UpstreamResponse {
        status,
        headers,
        error_text: None,
        body: UpstreamBody {
            stream: upstream,
            buffered: leftover,
            buffered_index: 0,
            framing,
            has_framed_end,
            uses_tls,
            end: BodyEndEvidence::default(),
            cancel: None,
            silence_timeout: streaming.then_some(config.socket_silence_timeout),
        },
    }, credential))
}

fn framing_from_headers(headers: &HashMap<String, String>) -> Framing {
    if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        return Framing::Chunked(ChunkState::Size);
    }
    let remaining = headers
        .get("content-length")
        .and_then(|value| value.trim().parse::<u64>().ok());
    Framing::Identity { remaining }
}

type ResponseHead = (u16, HashMap<String, String>, Vec<u8>);

fn read_head(stream: &mut dyn Read,timing:Option<(&TcpStream,Instant)>) -> Result<ResponseHead, UpstreamFailure> {
    let mut last_budget=Duration::MAX;
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    let header_end = loop {
        if raw.ends_with(b"\r\n\r\n") {
            break raw.len();
        }
        if raw.len() > MAX_UPSTREAM_HEADER_BYTES {
            return Err(UpstreamFailure::Protocol);
        }
        if let Some((socket,deadline))=timing {
            let left=remaining(deadline);
            if left.is_zero(){return Err(UpstreamFailure::Timeout);}
            if last_budget.saturating_sub(left)>=Duration::from_millis(1){
                socket.set_read_timeout(Some(left.max(Duration::from_millis(1)))).map_err(|_|UpstreamFailure::ConnectionError)?;
                last_budget=left;
            }
        }
        match stream.read(&mut byte) {
            Ok(0) => return Err(UpstreamFailure::Protocol),
            Ok(_) => raw.push(byte[0]),
            Err(error)
                if error.kind() == io::ErrorKind::TimedOut
                    || error.kind() == io::ErrorKind::WouldBlock =>
            {
                return Err(UpstreamFailure::Timeout)
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(UpstreamFailure::ConnectionError),
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(UpstreamFailure::Protocol)?;
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers
                .entry(name.trim().to_ascii_lowercase())
                .or_insert_with(|| value.trim().to_string());
        }
    }
    Ok((status, headers, raw[header_end..].to_vec()))
}

/// One item yielded by the cancellable SSE producer.
#[derive(Debug)]
pub enum StreamItem {
    Line(Vec<u8>),
    End,
    Error(StreamError),
}

/// A producer-side stream failure.
#[derive(Debug, Clone)]
pub struct StreamError {
    pub name: &'static str,
    pub timed_out: bool,
}

/// The result of polling the producer.
#[derive(Debug)]
pub enum NextItem {
    Line(Vec<u8>),
    End,
    Timeout,
    Error(StreamError),
}

/// Cancellable line producer over one upstream SSE body.
pub struct StreamReader {
    receiver: RefCell<Option<Receiver<StreamItem>>>,
    finished: Arc<AtomicBool>,
    terminal: Arc<OnceLock<StreamTerminal>>,
    cancel: Arc<AtomicBool>,
    #[cfg(test)]
    timeout_hook: RefCell<Option<Box<dyn Fn()>>>,
}

#[derive(Default)]
struct StreamTerminal {
    error: Option<StreamError>,
    body: BodyEndEvidence,
}

impl StreamReader {
    /// Start the producer; it owns `body` and closes it when it exits.
    pub fn start(mut body: UpstreamBody) -> Self {
        let (sender, receiver) = sync_channel(UPSTREAM_QUEUE_MAX);
        let finished = Arc::new(AtomicBool::new(false));
        let terminal = Arc::new(OnceLock::new());
        let cancel = Arc::new(AtomicBool::new(false));
        body.cancel = Some(Arc::clone(&cancel));
        let startup_result = prepare_stream(&mut body);
        let worker_finished = Arc::clone(&finished);
        let worker_terminal = Arc::clone(&terminal);
        let worker_cancel = Arc::clone(&cancel);
        thread::spawn(move || {
            produce(
                body,
                sender,
                worker_finished,
                worker_terminal,
                worker_cancel,
                startup_result,
            );
        });
        Self {
            receiver: RefCell::new(Some(receiver)),
            finished,
            terminal,
            cancel,
            #[cfg(test)]
            timeout_hook: RefCell::new(None),
        }
    }

    /// Poll for the next item; `Timeout` means the producer is still alive.
    pub fn next_item(&self, timeout: Duration) -> NextItem {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return NextItem::Timeout;
            }
            let slice = (deadline - now).min(Duration::from_millis(50));
            let received = {
                let mut receiver = self.receiver.borrow_mut();
                receiver
                    .as_mut()
                    .map(|receiver| receiver.recv_timeout(slice))
                    .unwrap_or(Err(RecvTimeoutError::Disconnected))
            };
            match received {
                Ok(StreamItem::Line(line)) => return NextItem::Line(line),
                Ok(StreamItem::End) => return NextItem::End,
                Ok(StreamItem::Error(error)) => return NextItem::Error(error),
                Err(RecvTimeoutError::Timeout) => {
                    #[cfg(test)]
                    if let Some(hook) = self.timeout_hook.borrow_mut().take() {
                        hook();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return self.finish(),
            }
        }
    }

    fn finish(&self) -> NextItem {
        if let Some(error) = self
            .terminal
            .get()
            .and_then(|terminal| terminal.error.clone())
        {
            NextItem::Error(error)
        } else {
            NextItem::End
        }
    }

    pub(crate) fn body_end_evidence(&self) -> BodyEndEvidence {
        self.terminal
            .get()
            .map(|terminal| terminal.body)
            .unwrap_or_default()
    }

    #[cfg(test)]
    fn set_timeout_hook(&self, hook: impl Fn() + 'static) {
        *self.timeout_hook.borrow_mut() = Some(Box::new(hook));
    }

    /// Stop at the next byte; the producer closes the upstream socket itself.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        drop(self.receiver.borrow_mut().take());
    }

    /// Wait for the producer to close the upstream socket.
    pub fn wait_finished(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.finished.load(Ordering::SeqCst) {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.finished.load(Ordering::SeqCst)
    }
}

fn prepare_stream(body: &mut UpstreamBody) -> io::Result<()> {
    let timeout = body.stream.read_timeout()?;
    body.silence_timeout = timeout.or(body.silence_timeout);
    body.stream.set_nonblocking(true)
}

impl Drop for StreamReader {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn produce(
    mut body: UpstreamBody,
    sender: SyncSender<StreamItem>,
    finished: Arc<AtomicBool>,
    terminal: Arc<OnceLock<StreamTerminal>>,
    cancel: Arc<AtomicBool>,
    startup_result: io::Result<()>,
) {
    let mut pending = Vec::new();
    let error = if startup_result.is_err() {
        Some(StreamError {
            name: UpstreamFailure::ConnectionError.name(),
            timed_out: false,
        })
    } else {
        loop {
            if cancel.load(Ordering::SeqCst) {
                break None;
            }
            match body.read_byte() {
                Ok(None) => {
                    if cancel.load(Ordering::SeqCst) {
                        break None;
                    }
                    if !pending.is_empty()
                        && sender
                            .send(StreamItem::Line(std::mem::take(&mut pending)))
                            .is_err()
                    {
                        break None;
                    }
                    break None;
                }
                Ok(Some(byte)) => {
                    pending.push(byte);
                    if pending.len() > MAX_UPSTREAM_LINE_BYTES {
                        break Some(StreamError {
                            name: "ValueError",
                            timed_out: false,
                        });
                    }
                    if byte == b'\n' {
                        let line = std::mem::take(&mut pending);
                        if sender.send(StreamItem::Line(line)).is_err() {
                            break None;
                        }
                    }
                }
                Err(failure) => {
                    if cancel.load(Ordering::SeqCst) {
                        break None;
                    }
                    break Some(StreamError {
                        name: failure.name(),
                        timed_out: failure == UpstreamFailure::Timeout,
                    });
                }
            }
        }
    };
    let body_end = body.end;
    drop(body);
    let _ = terminal.set(StreamTerminal {
        error,
        body: body_end,
    });
    finished.store(true, Ordering::SeqCst);
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// Read one already-decoded upstream response body, bounded by the memory cap.
pub fn read_body(mut body: UpstreamBody) -> Result<Vec<u8>, UpstreamFailure> {
    body.read_all()
}

/// Parse one JSON value from an upstream body.
pub fn parse_json(body: &[u8]) -> Result<Value, serde_json::Error> {
    serde_json::from_slice(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    enum TransportFixture {
        Tcp(TcpStream),
        TlsUnexpectedEof,
        EofAfterCancel {
            entered: mpsc::Sender<()>,
            release: mpsc::Receiver<()>,
        },
        CancelWithoutEnd {
            finished: Arc<AtomicBool>,
            dropped_before_finished: Arc<AtomicBool>,
        },
        ReadMustNotHappen,
        NonblockingSetupFailure,
        ReadTimeoutQueryFailure,
        ConfiguredSilence { waits: Arc<AtomicUsize> },
        QueueFilling {
            reached_257: mpsc::Sender<()>,
            reads: AtomicUsize,
        },
    }

    impl TransportFixture {
        fn uses_tls(&self) -> bool {
            matches!(self, Self::TlsUnexpectedEof)
        }
    }

    impl Read for TransportFixture {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self {
                Self::Tcp(stream) => stream.read(buffer),
                Self::TlsUnexpectedEof => {
                    Err(io::Error::from(io::ErrorKind::UnexpectedEof))
                }
                Self::EofAfterCancel { entered, release } => {
                    entered.send(()).expect("signal EOF read");
                    release
                        .recv_timeout(Duration::from_secs(1))
                        .expect("release EOF read");
                    Ok(0)
                }
                Self::ConfiguredSilence { .. } => {
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                }
                Self::QueueFilling {
                    reached_257,
                    reads,
                } => {
                    let read = reads.fetch_add(1, Ordering::SeqCst) + 1;
                    buffer[0] = b'\n';
                    if read == UPSTREAM_QUEUE_MAX + 1 {
                        let _ = reached_257.send(());
                    }
                    Ok(1)
                }
                Self::CancelWithoutEnd { .. } | Self::ReadMustNotHappen => {
                    panic!("the worker must stop before reading")
                }
                Self::NonblockingSetupFailure | Self::ReadTimeoutQueryFailure => {
                    panic!("the worker must stop before reading")
                }
            }
        }
    }

    impl Write for TransportFixture {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            match self {
                Self::Tcp(stream) => stream.write(buffer),
                _ => unreachable!("transport fixture is read-only"),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            match self {
                Self::Tcp(stream) => stream.flush(),
                _ => unreachable!("transport fixture is read-only"),
            }
        }
    }

    impl tls::UpstreamIo for TransportFixture {
        fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
            match self {
                Self::Tcp(stream) => stream.set_nonblocking(enabled),
                Self::NonblockingSetupFailure => {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                }
                Self::EofAfterCancel { .. } => Ok(()),
                Self::CancelWithoutEnd { .. } | Self::ReadMustNotHappen => Ok(()),
                Self::ReadTimeoutQueryFailure => {
                    unreachable!("a failed read-timeout query must stop before nonblocking setup")
                }
                Self::TlsUnexpectedEof
                | Self::ConfiguredSilence { .. }
                | Self::QueueFilling { .. } => Ok(()),
            }
        }

        fn read_timeout(&self) -> io::Result<Option<Duration>> {
            match self {
                Self::Tcp(stream) => stream.read_timeout(),
                Self::ReadTimeoutQueryFailure => {
                    Err(io::Error::from(io::ErrorKind::PermissionDenied))
                }
                Self::EofAfterCancel { .. } | Self::QueueFilling { .. } => {
                    Ok(Some(Duration::from_secs(10)))
                }
                Self::CancelWithoutEnd { .. } | Self::ReadMustNotHappen => Ok(None),
                Self::TlsUnexpectedEof | Self::ConfiguredSilence { .. } => Ok(None),
                Self::NonblockingSetupFailure => Ok(None),
            }
        }

        fn wait_readable(&self, timeout: Duration) -> io::Result<()> {
            match self {
                Self::Tcp(stream) => tls::UpstreamIo::wait_readable(stream, timeout),
                Self::TlsUnexpectedEof => Ok(()),
                Self::EofAfterCancel { .. } => {
                    unreachable!("the EOF fixture returns before entering readiness wait")
                }
                Self::CancelWithoutEnd { .. } | Self::ReadMustNotHappen => {
                    unreachable!("the worker must stop before readiness wait")
                }
                Self::ConfiguredSilence { waits } => {
                    waits.fetch_add(1, Ordering::SeqCst);
                    Err(io::Error::from(io::ErrorKind::TimedOut))
                }
                Self::NonblockingSetupFailure => {
                    unreachable!("a failed nonblocking setup must not enter readiness wait")
                }
                Self::ReadTimeoutQueryFailure => {
                    unreachable!("a failed read-timeout query must not enter readiness wait")
                }
                Self::QueueFilling { .. } => {
                    unreachable!("queue-filling fixture never returns WouldBlock")
                }
            }
        }
    }

    impl Drop for TransportFixture {
        fn drop(&mut self) {
            if let Self::CancelWithoutEnd {
                finished,
                dropped_before_finished,
            } = self
            {
                dropped_before_finished.store(!finished.load(Ordering::SeqCst), Ordering::SeqCst);
            }
        }
    }

    fn upstream_body(
        stream: TransportFixture,
        silence_timeout: Option<Duration>,
    ) -> UpstreamBody {
        let uses_tls = stream.uses_tls();
        UpstreamBody {
            stream: Box::new(stream),
            buffered: Vec::new(),
            buffered_index: 0,
            framing: Framing::Identity {
                remaining: uses_tls.then_some(7),
            },
            has_framed_end: uses_tls,
            uses_tls,
            end: BodyEndEvidence::default(),
            cancel: None,
            silence_timeout,
        }
    }

    fn test_stream_reader() -> (
        StreamReader,
        SyncSender<StreamItem>,
        Arc<AtomicBool>,
        Arc<OnceLock<StreamTerminal>>,
    ) {
        let (sender, receiver) = sync_channel(UPSTREAM_QUEUE_MAX);
        let finished = Arc::new(AtomicBool::new(false));
        let terminal = Arc::new(OnceLock::new());
        (
            StreamReader {
                receiver: RefCell::new(Some(receiver)),
                finished: Arc::clone(&finished),
                terminal: Arc::clone(&terminal),
                cancel: Arc::new(AtomicBool::new(false)),
                timeout_hook: RefCell::new(None),
            },
            sender,
            finished,
            terminal,
        )
    }

    fn expect_line(reader: &StreamReader, timeout: Duration, expected: &[u8]) {
        match reader.next_item(timeout) {
            NextItem::Line(line) => assert_eq!(line, expected),
            other => panic!(
                "expected {:?}, got {other:?}",
                String::from_utf8_lossy(expected)
            ),
        }
    }

    #[test]
    fn queued_lines_drain_after_timeout_before_eof() {
        let (reader, sender, finished, terminal) = test_stream_reader();
        reader.set_timeout_hook(move || {
            for line in [
                &b"data: first\n"[..],
                &b"data: second\n"[..],
                &b"data: last\n"[..],
                &b"data: [DONE]\n"[..],
            ] {
                sender
                    .send(StreamItem::Line(line.to_vec()))
                    .expect("queue line after receive timeout");
            }
            assert!(
                terminal.set(StreamTerminal::default()).is_ok(),
                "publish EOF once"
            );
            finished.store(true, Ordering::SeqCst);
        });

        expect_line(&reader, Duration::from_millis(100), b"data: first\n");
        expect_line(&reader, Duration::from_secs(1), b"data: second\n");
        expect_line(&reader, Duration::from_secs(1), b"data: last\n");
        expect_line(&reader, Duration::from_secs(1), b"data: [DONE]\n");
        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::End
        ));
    }

    #[test]
    fn queued_lines_drain_after_timeout_before_error() {
        let (reader, sender, finished, terminal) = test_stream_reader();
        reader.set_timeout_hook(move || {
            for line in [
                &b"data: first\n"[..],
                &b"data: second\n"[..],
                &b"data: last\n"[..],
                &b"data: [DONE]\n"[..],
            ] {
                sender
                    .send(StreamItem::Line(line.to_vec()))
                    .expect("queue line after receive timeout");
            }
            assert!(
                terminal
                    .set(StreamTerminal {
                        error: Some(StreamError {
                            name: "ConnectionError",
                            timed_out: false,
                        }),
                        body: BodyEndEvidence::default(),
                    })
                    .is_ok(),
                "publish Error once"
            );
            finished.store(true, Ordering::SeqCst);
        });

        expect_line(&reader, Duration::from_millis(100), b"data: first\n");
        expect_line(&reader, Duration::from_secs(1), b"data: second\n");
        expect_line(&reader, Duration::from_secs(1), b"data: last\n");
        expect_line(&reader, Duration::from_secs(1), b"data: [DONE]\n");
        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::Error(StreamError {
                name: "ConnectionError",
                timed_out: false,
            })
        ));
    }

    #[test]
    fn rustls_unexpected_eof_keeps_the_eof_contract_and_reports_transport_evidence() {
        let reader = StreamReader::start(upstream_body(
            TransportFixture::TlsUnexpectedEof,
            None,
        ));
        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::End
        ));
        let evidence = reader.body_end_evidence();
        assert_eq!(evidence.http_body, "truncated");
        assert_eq!(evidence.transport_end, "tls_unexpected_eof");
    }

    #[test]
    fn cancellation_after_observed_transport_eof_preserves_eof_evidence() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut body = upstream_body(
            TransportFixture::EofAfterCancel {
                entered: entered_tx,
                release: release_rx,
            },
            Some(Duration::from_secs(10)),
        );
        body.cancel = Some(Arc::clone(&cancel));
        let (sender, _receiver) = sync_channel(1);
        let finished = Arc::new(AtomicBool::new(false));
        let terminal = Arc::new(OnceLock::new());
        let worker_finished = Arc::clone(&finished);
        let worker_terminal = Arc::clone(&terminal);
        let worker_cancel = Arc::clone(&cancel);
        let worker = thread::spawn(move || {
            produce(
                body,
                sender,
                worker_finished,
                worker_terminal,
                worker_cancel,
                Ok(()),
            );
        });

        entered_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("worker must enter the transport read");
        cancel.store(true, Ordering::SeqCst);
        release_tx.send(()).expect("release EOF read");
        worker.join().expect("EOF worker");

        assert!(finished.load(Ordering::SeqCst));
        let terminal = terminal.get().expect("stream terminal published");
        assert!(terminal.error.is_none(), "cancel is not an upstream fault");
        assert_eq!(terminal.body.transport_end, "tcp_eof");
        assert_eq!(terminal.body.http_body, "unknown");
    }

    #[test]
    fn cancellation_without_observed_end_keeps_unknown_evidence() {
        let cancel = Arc::new(AtomicBool::new(true));
        let finished = Arc::new(AtomicBool::new(false));
        let dropped_before_finished = Arc::new(AtomicBool::new(false));
        let mut body = upstream_body(
            TransportFixture::CancelWithoutEnd {
                finished: Arc::clone(&finished),
                dropped_before_finished: Arc::clone(&dropped_before_finished),
            },
            Some(Duration::from_secs(10)),
        );
        body.cancel = Some(Arc::clone(&cancel));
        let (sender, _receiver) = sync_channel(1);
        let terminal = Arc::new(OnceLock::new());

        produce(
            body,
            sender,
            Arc::clone(&finished),
            Arc::clone(&terminal),
            cancel,
            Ok(()),
        );

        assert!(finished.load(Ordering::SeqCst));
        assert!(
            dropped_before_finished.load(Ordering::SeqCst),
            "the body must close before the worker is published as finished"
        );
        let terminal = terminal.get().expect("stream terminal published");
        assert!(terminal.error.is_none(), "cancel is not an upstream fault");
        assert_eq!(terminal.body.transport_end, "unknown");
        assert_eq!(terminal.body.http_body, "unknown");
    }

    #[test]
    fn a_complete_http_body_keeps_completion_evidence() {
        let mut body = upstream_body(
            TransportFixture::ReadMustNotHappen,
            Some(Duration::from_secs(10)),
        );
        body.framing = Framing::Identity { remaining: Some(0) };
        let (sender, _receiver) = sync_channel(1);
        let finished = Arc::new(AtomicBool::new(false));
        let terminal = Arc::new(OnceLock::new());

        produce(
            body,
            sender,
            Arc::clone(&finished),
            Arc::clone(&terminal),
            Arc::new(AtomicBool::new(false)),
            Ok(()),
        );

        assert!(finished.load(Ordering::SeqCst));
        let terminal = terminal.get().expect("stream terminal published");
        assert!(terminal.error.is_none());
        assert_eq!(terminal.body.transport_end, "unknown");
        assert_eq!(terminal.body.http_body, "complete");
    }

    #[test]
    fn cancelling_a_blocked_reader_finishes_the_worker() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stream fixture");
        let address = listener.local_addr().expect("stream fixture address");
        let peer =
            thread::spawn(move || TcpStream::connect(address).expect("connect stream fixture"));
        let (socket, _) = listener.accept().expect("accept stream fixture");
        let peer = peer.join().expect("stream fixture thread");
        let _ = socket.set_read_timeout(Some(Duration::from_secs(10)));
        let reader = StreamReader::start(upstream_body(
            TransportFixture::Tcp(socket),
            Some(Duration::from_secs(10)),
        ));

        assert!(matches!(
            reader.next_item(Duration::from_millis(50)),
            NextItem::Timeout
        ));
        reader.cancel();
        assert!(
            reader.wait_finished(Duration::from_secs(1)),
            "cancellation must end the bounded upstream read"
        );
        drop(peer);
    }

    #[test]
    fn peer_hup_returns_the_real_transport_eof() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind eof fixture");
        let address = listener.local_addr().expect("eof fixture address");
        let peer = thread::spawn(move || TcpStream::connect(address).expect("connect eof fixture"));
        let (socket, _) = listener.accept().expect("accept eof fixture");
        let peer = peer.join().expect("eof fixture thread");
        let _ = socket.set_read_timeout(Some(Duration::from_secs(10)));
        let reader = StreamReader::start(upstream_body(
            TransportFixture::Tcp(socket),
            Some(Duration::from_secs(10)),
        ));
        drop(peer);

        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::End
        ));
        assert_eq!(reader.body_end_evidence().transport_end, "tcp_eof");
    }

    #[test]
    fn a_discarded_error_probe_does_not_enter_the_producer_wait() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind error fixture");
        let address = listener.local_addr().expect("error fixture address");
        let peer =
            thread::spawn(move || TcpStream::connect(address).expect("connect error fixture"));
        let (socket, _) = listener.accept().expect("accept error fixture");
        let peer = peer.join().expect("error fixture thread");
        let mut response = UpstreamResponse {
            status: 500,
            headers: HashMap::new(),
            body: upstream_body(
                TransportFixture::Tcp(socket),
                Some(Duration::from_secs(10)),
            ),
            error_text: None,
        };
        let started = Instant::now();
        assert_eq!(
            response.read_discarded_error_text(),
            Err(UpstreamFailure::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(peer);
    }

    #[test]
    fn a_nonblocking_setup_failure_ends_as_a_read_error() {
        let reader = StreamReader::start(upstream_body(
            TransportFixture::NonblockingSetupFailure,
            Some(Duration::from_secs(10)),
        ));
        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::Error(StreamError {
                name: "ConnectionError",
                timed_out: false,
            })
        ));
    }

    #[test]
    fn a_read_timeout_query_failure_ends_as_a_connection_error() {
        let reader = StreamReader::start(upstream_body(
            TransportFixture::ReadTimeoutQueryFailure,
            Some(Duration::from_secs(10)),
        ));
        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::Error(StreamError {
                name: "ConnectionError",
                timed_out: false,
            })
        ));
    }

    #[test]
    fn a_legal_missing_read_timeout_preserves_the_configured_silence_budget() {
        let waits = Arc::new(AtomicUsize::new(0));
        let reader = StreamReader::start(upstream_body(
            TransportFixture::ConfiguredSilence {
                waits: Arc::clone(&waits),
            },
            Some(Duration::from_millis(25)),
        ));
        assert!(matches!(
            reader.next_item(Duration::from_secs(1)),
            NextItem::Error(StreamError {
                name: "Timeout",
                timed_out: true,
            })
        ));
        assert!(
            waits.load(Ordering::SeqCst) > 0,
            "the configured silence budget must drive readiness waits"
        );
    }

    #[test]
    fn cancelling_twice_finishes_a_worker_blocked_on_a_full_queue() {
        let (reached_257, queue_full) = mpsc::channel();
        let reader = StreamReader::start(upstream_body(
            TransportFixture::QueueFilling {
                reached_257,
                reads: AtomicUsize::new(0),
            },
            Some(Duration::from_secs(10)),
        ));
        queue_full
            .recv_timeout(Duration::from_secs(1))
            .expect("worker must reach the 257th line and block on the full queue");

        reader.cancel();
        reader.cancel();

        assert!(
            reader.wait_finished(Duration::from_secs(1)),
            "dropping the receiver must release a worker blocked on the full queue"
        );
    }
}
