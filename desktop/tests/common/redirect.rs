//! Shared, loopback-only checks at the desktop client boundary.
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

pub fn assert_rejected(
    token: Option<&str>,
    route: &str,
    with_location: bool,
    body: &str,
    fetch_error: impl Fn(&str) -> String,
) {
    assert_rejected_with("GET", route, with_location, body, fetch_error, token);
}

#[allow(dead_code)]
pub fn assert_post_rejected(
    route: &str,
    secret: &str,
    with_location: bool,
    body: &str,
    fetch_error: impl Fn(&str) -> String,
) {
    assert_rejected_with(
        "POST",
        route,
        with_location,
        body,
        fetch_error,
        Some(secret),
    );
}

fn assert_rejected_with(
    method: &str,
    route: &str,
    with_location: bool,
    body: &str,
    fetch_error: impl Fn(&str) -> String,
    token: Option<&str>,
) {
    for code in [300, 301, 302, 303, 304, 307, 308, 399] {
        let target = listener();
        let origin = listener();
        let base = format!("http://{}", origin.local_addr().unwrap());
        let location = if with_location {
            format!(
                "Location: http://{}/must-not-be-contacted\r\n",
                target.local_addr().unwrap()
            )
        } else {
            String::new()
        };
        let wire = format!(
            "HTTP/1.1 {code} Redirect\r\n{location}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let control = token.map(str::to_owned);
        let server = thread::spawn(move || {
            if let Some(control) = control {
                crate::desktop_identity::prove(&origin, &control);
            }
            reply(origin, wire)
        });
        let error = fetch_error(&base);
        assert_eq!(server.join().unwrap(), format!("{method} {route} HTTP/1.1"));
        // A synchronous redirect must have connected by now. Inspect the
        // pending queue directly, with no background polling race.
        assert!(
            matches!(target.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock),
            "{code} must not contact the Location target"
        );
        assert!(error.contains("拒绝重定向"), "{error}");
        assert!(error.contains(&format!("HTTP {code}")), "{error}");
        let mut forbidden = vec![
            "example.com",
            "127.0.0.1",
            "http://",
            "https://",
            "must-not-be-contacted",
            "Location",
            "Content-Type",
            "redirect-body-marker",
            "status code",
            "地址",
            "路径",
            route,
            base.as_str(),
        ];
        forbidden.extend(token);
        for marker in forbidden {
            assert!(!error.contains(marker), "{error}");
        }
    }
}

fn listener() -> TcpListener {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

fn reply(listener: TcpListener, wire: String) -> String {
    // TcpListener has no accept timeout. Bound the fixture even if a broken
    // client returns without connecting, and yield between WouldBlock errors.
    let until = Instant::now() + Duration::from_secs(3);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => panic!("waiting for the original request: {e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut lines = BufReader::new(&stream).lines();
    let request = lines.next().expect("request line").unwrap();
    assert!(
        lines.any(|line| line.unwrap().is_empty()),
        "complete request headers"
    );
    stream.write_all(wire.as_bytes()).unwrap();
    request
}
