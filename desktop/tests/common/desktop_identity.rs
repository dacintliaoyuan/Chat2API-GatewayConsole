//! Loopback fixture for desktop clients. The probe never carries the control
//! header. A subsequent connection must still authenticate the actual command.
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use um_desktop::gateway::ControlToken;
use um_gateway::desktop_identity::{answer, CHALLENGE_HEADER, PROOF_HEADER};

pub fn accept(listener: &TcpListener) -> TcpStream {
    // A regression that refuses the request must fail the fixture, not hang join().
    listener.set_nonblocking(true).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return socket;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("waiting for the local client: {e}"),
        }
    }
}

fn headers(reader: &mut BufReader<&TcpStream>) -> String {
    let mut text = String::new();
    while !text.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut text).unwrap() > 0);
    }
    text
}

pub fn prove(listener: &TcpListener, token: &str) {
    let mut socket = accept(listener);
    let request = headers(&mut BufReader::new(&socket));
    assert!(request.starts_with("GET /health HTTP/1.1\r\n"));
    assert!(!request.to_ascii_lowercase().contains("x-admin-control"));
    assert!(!request.contains(token));
    let mut challenges = request.lines().filter_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(CHALLENGE_HEADER)
            .then_some(value.trim())
    });
    let proof = answer(token, challenges.next().expect("challenge")).expect("valid nonce");
    assert!(challenges.next().is_none());
    let body = r#"{"status":"ok","chat2api_version":"fixture"}"#;
    write!(
        socket,
        "HTTP/1.1 200 OK\r\n{PROOF_HEADER}: {proof}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ).unwrap();
}

#[allow(dead_code)]
pub fn serve_once(
    token: &ControlToken,
    status: &str,
    body: &str,
) -> (SocketAddr, Receiver<String>, JoinHandle<()>) {
    serve_with_length(token, status, body, body.len())
}

#[allow(dead_code)]
pub fn serve_with_length(
    token: &ControlToken,
    status: &str,
    body: &str,
    length: usize,
) -> (SocketAddr, Receiver<String>, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    let token = token.clone();
    let wire = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    );
    let handle = thread::spawn(move || {
        prove(&listener, token.expose());
        let mut stream = accept(&listener);
        let mut reader = BufReader::new(&stream);
        let head = headers(&mut reader);
        let mut size = 0;
        let mut authorized = false;
        for (key, value) in head.lines().filter_map(|line| line.split_once(':')) {
            if key.eq_ignore_ascii_case("content-length") {
                size = value.trim().parse::<usize>().unwrap();
            } else if key.eq_ignore_ascii_case("x-admin-control") {
                authorized = value.trim() == token.expose();
            }
        }
        assert!(authorized);
        let mut payload = vec![0; size];
        reader.read_exact(&mut payload).unwrap();
        sender
            .send(head + &String::from_utf8(payload).unwrap())
            .unwrap();
        stream.write_all(wire.as_bytes()).unwrap();
    });
    (address, receiver, handle)
}
