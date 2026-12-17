//! Server-side run-log history for the log page (#158).
//!
//! The history layer reads the gateway's `/admin/um/logs` face; the live layer
//! keeps tailing the instance's own `gateway.log`. These tests exercise the
//! external behaviour: the five time windows, the multi-select level filter, the
//! gateway source closed set, load-earlier appends and the failure/empty states.

use chrono::{DateTime, Local, TimeZone};
use serde_json::json;
use um_desktop::log_history::{
    append_history_rows, filter_history_rows, history_failure, level_label, parse_history_payload,
    source_label, HistoryClient, HistoryQuery, HistoryRange, HistoryRow, HttpHistoryClient,
    LevelSelection,
};
use um_desktop::overview::Tone;

fn at(text: &str) -> DateTime<Local> {
    DateTime::parse_from_rfc3339(text)
        .expect("rfc3339")
        .with_timezone(&Local)
}

#[test]
fn the_five_ranges_map_to_their_since_windows_and_all_has_no_since() {
    let now = Local
        .with_ymd_and_hms(2026, 11, 23, 12, 0, 0)
        .single()
        .expect("local noon");
    let midnight = Local
        .with_ymd_and_hms(2026, 11, 23, 0, 0, 0)
        .single()
        .expect("local midnight");
    assert_eq!(
        HistoryRange::Today.since(now),
        Some(midnight.timestamp_millis())
    );
    assert_eq!(
        HistoryRange::Day.since(now),
        Some(now.timestamp_millis() - 24 * 60 * 60 * 1000)
    );
    assert_eq!(
        HistoryRange::Week.since(now),
        Some(now.timestamp_millis() - 7 * 24 * 60 * 60 * 1000)
    );
    assert_eq!(
        HistoryRange::Month.since(now),
        Some(now.timestamp_millis() - 30 * 24 * 60 * 60 * 1000)
    );
    assert_eq!(HistoryRange::All.since(now), None);

    assert_eq!(HistoryRange::Today.index(), 0);
    assert_eq!(HistoryRange::Day.index(), 1);
    assert_eq!(HistoryRange::Week.index(), 2);
    assert_eq!(HistoryRange::Month.index(), 3);
    assert_eq!(HistoryRange::All.index(), 4);
    assert_eq!(HistoryRange::from_index(4), HistoryRange::All);
    assert_eq!(HistoryRange::All.key(), "all");
}

#[test]
fn the_query_sends_repeated_levels_source_cursor_and_limit() {
    let now = at("2026-11-23T12:00:00+08:00");
    let query = HistoryQuery {
        range: HistoryRange::Day,
        levels: LevelSelection::from_flags(true, true, false, false),
        source: "chat2api".to_string(),
        keyword: "timeout".to_string(),
        cursor: Some("123".to_string()),
        limit: 100,
    };
    let text = query.query_string(now);
    assert!(
        text.contains(&format!("since={}", now.timestamp_millis() - 86_400_000)),
        "{text}"
    );
    assert!(text.contains("level=error"), "{text}");
    assert!(text.contains("level=warn"), "{text}");
    assert!(!text.contains("level=info"), "{text}");
    assert!(text.contains("source=chat2api"), "{text}");
    assert!(text.contains("cursor=123"), "{text}");
    assert!(text.contains("limit=100"), "{text}");
}

fn serve_once(
    status: &str,
    body: &str,
) -> (
    std::net::SocketAddr,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    serve_with_length(status, body, body.len())
}

fn serve_with_length(
    status: &str,
    body: &str,
    length: usize,
) -> (
    std::net::SocketAddr,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake history server");
    listener.set_nonblocking(true).expect("nonblocking fixture");
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = channel();
    let status = status.to_string();
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let (mut stream, _) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "fixture request timed out"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("fixture accept failed: {error}"),
            }
        };
        stream
            .set_nonblocking(false)
            .expect("blocking fixture stream");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("read timeout");
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk).expect("read request");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if String::from_utf8_lossy(&buffer).contains("\r\n\r\n") {
                break;
            }
        }
        sender
            .send(String::from_utf8_lossy(&buffer).into_owned())
            .expect("send request");
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            length
        );
        stream
            .write_all(response.as_bytes())
            .expect("write response");
    });
    (address, receiver, handle)
}

fn marker_query(source: &str, keyword: &str) -> HistoryQuery {
    HistoryQuery {
        range: HistoryRange::All,
        levels: LevelSelection::default(),
        source: source.to_string(),
        keyword: keyword.to_string(),
        cursor: None,
        limit: 100,
    }
}

#[test]
fn an_http_history_error_omits_url_query_and_response_body() {
    let body = r#"{"error":{"message":"fixture-response-detail-secret","password":"fixture-response-password-secret"},"raw":"fixture-response-raw-secret"}"#;
    let (address, request, server) = serve_once("503 Service Unavailable", body);
    let base = format!("http://{address}");
    let token = um_desktop::gateway::ControlToken::parse(&"ab".repeat(32)).expect("token");
    let query = marker_query(
        "api_key=fixture-query-source-secret",
        "fixture-query-keyword-secret",
    );
    let error = HttpHistoryClient::with_timeout(std::time::Duration::from_secs(2))
        .read_history(&base, &token, &query)
        .expect_err("503 must fail");
    let request = request
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("fixture request");
    assert!(request.starts_with("GET /admin/um/logs?"), "{request}");
    assert!(
        request.contains("source=api_key%3Dfixture-query-source-secret"),
        "{request}"
    );
    server.join().unwrap();

    assert!(error.contains("请求失败"), "{error}");
    assert!(error.contains("HTTP 503"), "{error}");
    assert!(!error.contains("连接被拒绝"), "{error}");
    assert!(!error.contains("JSON"), "{error}");
    for leaked in [
        base.as_str(),
        "127.0.0.1",
        "/admin/um/logs",
        "source=",
        "api_key",
        "fixture-query-source-secret",
        "fixture-query-keyword-secret",
        "fixture-response-detail-secret",
        "fixture-response-password-secret",
        "fixture-response-raw-secret",
    ] {
        assert!(!error.contains(leaked), "{leaked} leaked in {error}");
    }
}

#[test]
fn an_invalid_json_history_error_omits_url_query_and_response_body() {
    let body = r#"{"fixture-response-raw-secret":"fixture-response-detail-secret","unterminated":"#;
    let (address, request, server) = serve_once("200 OK", body);
    let base = format!("http://{address}");
    let token = um_desktop::gateway::ControlToken::parse(&"cd".repeat(32)).expect("token");
    let query = marker_query(
        "api_key=fixture-invalid-source-secret",
        "fixture-invalid-keyword-secret",
    );
    let error = HttpHistoryClient::with_timeout(std::time::Duration::from_secs(2))
        .read_history(&base, &token, &query)
        .expect_err("invalid JSON must fail");
    let request = request
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("fixture request");
    assert!(
        request.contains("source=api_key%3Dfixture-invalid-source-secret"),
        "{request}"
    );
    server.join().unwrap();

    assert!(error.contains("请求失败"), "{error}");
    assert!(error.contains("无效 JSON"), "{error}");
    assert!(!error.contains("HTTP"), "{error}");
    assert!(!error.contains("连接被拒绝"), "{error}");
    for leaked in [
        base.as_str(),
        "127.0.0.1",
        "/admin/um/logs",
        "source=",
        "api_key",
        "fixture-invalid-source-secret",
        "fixture-invalid-keyword-secret",
        "fixture-response-raw-secret",
        "fixture-response-detail-secret",
    ] {
        assert!(!error.contains(leaked), "{leaked} leaked in {error}");
    }
}

#[test]
fn history_body_cut_short_omits_the_query_and_the_response_fragment() {
    let body = r#"{"secret":"fixture-truncated-response-secret"}"#;
    let (address, request, server) = serve_with_length("200 OK", body, body.len() + 32);
    let query = marker_query("api_key=fixture-truncated-source", "fixture-local-keyword");
    let error = HttpHistoryClient::with_timeout(std::time::Duration::from_secs(2))
        .read_history(
            &format!("http://{address}"),
            &um_desktop::gateway::ControlToken::parse(&"ef".repeat(32)).unwrap(),
            &query,
        )
        .expect_err("an incomplete body must fail even after a valid JSON prefix");
    server.join().unwrap();
    let sent = request.recv().unwrap();
    assert!(sent.contains("source=api_key%3Dfixture-truncated-source"));
    assert!(!sent.contains("fixture-local-keyword"));
    assert!(error.contains("响应未完整接收"), "{error}");
    for marker in ["127.0.0.1", "source=", "fixture-", "无效 JSON"] {
        assert!(!error.contains(marker), "{error}");
    }
}

#[test]
fn level_selection_is_multi_select_and_unfiled_rows_show_when_empty() {
    let all = LevelSelection::default();
    assert!(all.matches("error"));
    assert!(all.matches("unknown"));
    assert!(all.matches("raw"));

    let errors = all.toggle("error");
    assert!(errors.matches("error"));
    assert!(!errors.matches("warn"));
    assert!(!errors.matches("unknown"), "未分级行只在没有级别筛选时显示");

    let errors_warn = errors.toggle("warn");
    assert!(errors_warn.matches("error"));
    assert!(errors_warn.matches("warn"));
    assert!(!errors_warn.matches("info"));
    assert_eq!(errors_warn.keys(), vec!["error", "warn"]);
}

#[test]
fn the_gateway_closed_sets_render_known_values_and_label_unknown_ones() {
    assert_eq!(level_label("error"), "错误");
    assert_eq!(level_label("warn"), "警告");
    assert_eq!(level_label("info"), "信息");
    assert_eq!(level_label("debug"), "调试");
    assert_eq!(level_label("unknown"), "未分级");
    assert_eq!(level_label("raw"), "原始");
    assert_eq!(level_label("trace"), "未知");

    let sources = vec!["chat2api".to_string()];
    assert_eq!(source_label("chat2api", &sources), "chat2api");
    assert_eq!(source_label("ghost", &sources), "未知");
    assert_eq!(source_label("", &sources), "未知");
}

#[test]
fn the_history_payload_parses_rows_sources_and_the_earlier_cursor() {
    let payload = json!({
        "status": "ok",
        "error": null,
        "lines": [
            {"key": "10", "at": 1000, "level": "error", "source": "chat2api", "text": "boom", "requestId": "req-1"},
            {"key": "9", "at": 2000, "level": "trace", "source": "ghost", "text": "mystery"},
            {"key": "8", "at": null, "level": "unknown", "source": "chat2api", "text": "raw"}
        ],
        "sources": ["chat2api"],
        "scope": "bounded",
        "earlier": "8"
    });
    let view = parse_history_payload(&payload).expect("history");
    assert_eq!(view.sources, vec!["chat2api"]);
    assert_eq!(view.rows.len(), 3);
    assert_eq!(view.rows[0].key, "10");
    assert_eq!(view.rows[0].at, Some(1000));
    assert_eq!(view.rows[0].level, "错误");
    assert_eq!(view.rows[0].source, "chat2api");
    assert!(view.rows[0].text.contains("boom"));
    assert_eq!(view.rows[1].level, "未知");
    assert_eq!(view.rows[1].source, "未知");
    assert_eq!(view.rows[2].level, "未分级");
    assert_eq!(view.earlier, Some("8".to_string()));
    assert_eq!(view.note, "");
    assert!(!view.empty);
}

#[test]
fn history_rows_redact_complex_json_without_dropping_safe_fields() {
    const REQUEST_ID: &str = "f314e7d8c7526367baec95ac155b6406";
    let line = json!({
        "time": "2026-11-20T10:00:00+08:00",
        "level": "warn",
        "event": "upstream_retry",
        "request_id": REQUEST_ID,
        "input_tokens": 123,
        "output_tokens": 45,
        "safe": "KEEP-ME",
        "note": r#"{"nested":"{\"p\u0061ssword\":\"TEST-HISTORY-NESTED\"}"}"#,
        "password": "first\"TEST-QUOTE",
        "authorization": "first,TEST-COMMA",
        "secret": {"nested": "TEST-SUB"},
        "api_key": ["TEST-ARR", "TEST-ARR2"]
    })
    .to_string();
    let payload = json!({
        "status": "ok",
        "error": null,
        "lines": [
            {
                "key": "10",
                "at": 1000,
                "level": "warn",
                "source": "chat2api",
                "text": line,
                "requestId": REQUEST_ID
            },
            {
                "key": "11",
                "at": 1001,
                "level": "raw",
                "source": "chat2api",
                "text": r#"KEEP-ME authorization={"x":["TEST-1","TEST-2"]} TAIL-ME"#,
                "requestId": null
            }
        ],
        "sources": ["chat2api"],
        "earlier": null
    });
    let view = parse_history_payload(&payload).expect("history");
    let row = &view.rows[0];
    for text in [&row.text, &row.detail] {
        assert!(!text.contains("TEST-"), "{text}");
        for safe in [
            REQUEST_ID,
            "KEEP-ME",
            "input_tokens\":123",
            "output_tokens\":45",
        ] {
            assert!(text.contains(safe), "missing {safe}: {text}");
        }
        assert!(text.contains("[redacted]"), "{text}");
    }
    let inline = &view.rows[1];
    for text in [&inline.text, &inline.detail] {
        assert!(!text.contains("TEST-"), "{text}");
        assert!(text.contains("KEEP-ME"), "{text}");
        assert!(text.contains("TAIL-ME"), "{text}");
        assert!(text.contains("authorization=[redacted]"), "{text}");
    }
}

#[test]
fn an_empty_history_page_is_a_legal_empty_state_not_no_more_history() {
    let payload = json!({
        "status": "ok",
        "error": null,
        "lines": [],
        "sources": ["chat2api"],
        "scope": "bounded",
        "earlier": null
    });
    let view = parse_history_payload(&payload).expect("history");
    assert!(view.empty);
    assert!(view.rows.is_empty());
    assert!(view.status.contains("没有符合"), "{}", view.status);
    assert_eq!(view.note, "没有更早记录");
    assert_eq!(view.tone, Tone::Neutral);
}

#[test]
fn a_last_page_says_there_are_no_earlier_records() {
    let payload = json!({
        "status": "ok",
        "error": null,
        "lines": [
            {"key": "1", "at": 1000, "level": "info", "source": "chat2api", "text": "only"}
        ],
        "sources": ["chat2api"],
        "earlier": null
    });
    let view = parse_history_payload(&payload).expect("history");
    assert_eq!(view.earlier, None);
    assert_eq!(view.note, "没有更早记录");
}

#[test]
fn a_missing_log_file_is_a_read_failure_with_its_reason() {
    let payload = json!({
        "status": "missing",
        "error": "file_missing",
        "lines": [],
        "sources": ["chat2api"],
        "earlier": null,
        "coverage": {"note": "日志文件缺失不是合法空列表"}
    });
    let view = parse_history_payload(&payload).expect("history");
    assert_eq!(view.tone, Tone::Bad);
    assert!(view.status.contains("日志文件缺失"), "{}", view.status);
    assert!(view.status.contains("file_missing"), "{}", view.status);
    assert!(!view.empty);
}

#[test]
fn a_malformed_payload_is_an_error_not_an_empty_history() {
    let error = parse_history_payload(&json!({"status": "ok", "sources": []}))
        .expect_err("missing lines must fail");
    assert!(error.contains("lines"), "{error}");
}

#[test]
fn the_keyword_filter_only_narrows_the_history_rows() {
    let mut timeout = row("2");
    timeout.text = "request timeout".to_string();
    timeout.detail = "request timeout".to_string();
    let rows = vec![row("1"), timeout];
    assert_eq!(filter_history_rows(&rows, "").len(), 2);
    let filtered = filter_history_rows(&rows, " TIMEOUT ");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].key, "2");
    assert!(filter_history_rows(&rows, "missing").is_empty());
}

#[test]
fn loading_earlier_appends_older_rows_without_repeating_keys() {
    let previous = vec![row("10"), row("9")];
    let page = view(vec![row("8"), row("7")], Some("7"));
    let rows = append_history_rows(&previous, &page);
    assert_eq!(
        rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
        vec!["10", "9", "8", "7"]
    );
}

#[test]
fn a_failed_read_keeps_the_previous_rows_and_shows_the_reason() {
    let previous = view(vec![row("10")], Some("10"));
    let failure = history_failure("连接被拒绝".to_string(), Some(&previous));
    assert_eq!(failure.rows, previous.rows);
    assert_eq!(failure.sources, previous.sources);
    assert_eq!(failure.earlier, previous.earlier);
    assert!(failure.status.contains("连接被拒绝"), "{}", failure.status);
    assert_eq!(failure.tone, Tone::Bad);
}

fn row(key: &str) -> HistoryRow {
    HistoryRow {
        key: key.to_string(),
        at: Some(1000),
        level: "信息".to_string(),
        source: "chat2api".to_string(),
        text: format!("line-{key}"),
        detail: format!("line-{key}"),
    }
}

fn view(rows: Vec<HistoryRow>, earlier: Option<&str>) -> um_desktop::log_history::HistoryView {
    um_desktop::log_history::HistoryView {
        status: format!("本页 {} 条", rows.len()),
        tone: Tone::Good,
        rows,
        sources: vec!["chat2api".to_string()],
        earlier: earlier.map(str::to_string),
        empty: false,
        note: if earlier.is_none() {
            "没有更早记录".to_string()
        } else {
            String::new()
        },
    }
}
