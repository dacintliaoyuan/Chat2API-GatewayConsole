//! Exercise the actual client boundary against a changing loopback listener.
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;
use um_desktop::access_info::{AccessInfoReader, HttpAccessInfoReader};
use um_desktop::gateway::{ControlToken, DrainAction, GatewayHttp, HttpGateway};
use um_gateway::desktop_identity::{answer, CHALLENGE_HEADER, PROOF_HEADER};

#[path = "common/desktop_identity.rs"]
mod desktop_identity;

#[test]
fn no_read_or_control_is_sent_before_the_listener_proves_its_identity() {
    let timeout = Duration::from_secs(3);
    let token = ControlToken::parse(&"ce".repeat(32)).unwrap();
    let http = HttpGateway::with_timeout(timeout);
    let reader = HttpAccessInfoReader::with_timeout(timeout);
    let lease = "ed".repeat(32);
    let mut challenges = std::collections::HashSet::new();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let target = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    target.set_nonblocking(true).unwrap();
    let redirect = target.local_addr().unwrap();
    let mut previous = None;
    for index in 0..7 {
        let server_listener = listener.try_clone().unwrap();
        let expected = token.clone();
        let replay = previous.take();
        let server = thread::spawn(move || {
            let mut socket = desktop_identity::accept(&server_listener);
            let lines = BufReader::new(&socket)
                .lines()
                .map(Result::unwrap)
                .take_while(|line| !line.is_empty())
                .collect::<Vec<_>>();
            let nonce = lines
                .iter()
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case(CHALLENGE_HEADER))
                .expect("challenge")
                .1
                .trim();
            let correct = answer(expected.expose(), nonce).unwrap();
            let one = format!("{PROOF_HEADER}: {correct}\r\n");
            let headers = match index {
                0 => String::new(),
                1 => format!(
                    "{PROOF_HEADER}: {}\r\n",
                    answer(&"ac".repeat(32), nonce).unwrap()
                ),
                2 => format!("{PROOF_HEADER}: {}\r\n", replay.unwrap()),
                3 => one.repeat(2),
                5 | 6 => one,
                _ => format!("{one}Location: http://{redirect}/must-not-be-contacted\r\n"),
            };
            let status = match index {
                4 => "307 Temporary Redirect",
                5 => "201 Created",
                6 => "204 No Content",
                _ => "200 OK",
            };
            let body = r#"{"status":"ok","chat2api_version":"fixture","in_flight":0}"#;
            let body = if index == 6 { "" } else { body };
            write!(
                socket,
                "HTTP/1.1 {status}\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).unwrap();
            (lines, correct)
        });
        let result = match index {
            0 => reader.read_connection(&base, &token).map(|_| ()),
            1 | 5 | 6 => http.shutdown(&base, &token),
            i => {
                let action = [DrainAction::Wait, DrainAction::Cancel, DrainAction::Commit][i - 2];
                http.port_switch_drain(&base, &token, &lease, action)
                    .map(|_| ())
            }
        };
        let (lines, proof) = server.join().unwrap();
        previous = Some(proof);
        assert_eq!(lines[0], "GET /health HTTP/1.1");
        assert!(!lines
            .iter()
            .any(|line| line.to_ascii_lowercase().contains("x-admin-control")
                || line.contains(token.expose())
                || line.contains(&lease)));
        let nonce = lines
            .iter()
            .filter_map(|s| s.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case(CHALLENGE_HEADER))
            .unwrap()
            .1
            .trim();
        assert_eq!(nonce.len(), 64);
        assert!(challenges.insert(nonce.to_string()));
        let err = result.expect_err("missing or invalid proof must fail");
        assert!(!err.contains(token.expose()) && !err.contains(&lease) && !err.contains(nonce));
        assert!(!err.contains("must-not-be-contacted"));
        if index != 0 {
            assert_eq!(err, "未能确认本机网关归属，未发送管理请求");
        }
        for pending in [&listener, &target] {
            assert!(matches!(pending.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
        }
    }
}
