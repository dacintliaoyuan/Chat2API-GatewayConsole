use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;

use serde_json::json;
use um_console::local_um::{read_ledger, UM_LEDGER_RECORD_LIMIT, UM_MAX_READ_BYTES};
use um_test_harness::TempDataDir;

const RECORD_BYTES: usize = 256;
const RECORD_TIME: &str = "2026-12-16T00:00:00+08:00";

fn record_sized_at(
    index: usize,
    time: &str,
    bytes: usize,
    ending: &[u8],
    prefix: &[u8],
) -> Vec<u8> {
    assert!(bytes >= ending.len() + prefix.len());
    let content_bytes = bytes - ending.len();
    let json = format!(r#"{{"time":"{time}","model":"m{index:06}"}}"#);
    let mut line = prefix.to_vec();
    line.extend(json.into_bytes());
    assert!(line.len() <= content_bytes);
    line.resize(content_bytes, b' ');
    line.extend_from_slice(ending);
    assert_eq!(line.len(), bytes);
    line
}

fn record_at(index: usize, time: &str, ending: &[u8]) -> Vec<u8> {
    record_sized_at(index, time, RECORD_BYTES, ending, &[])
}

fn record(index: usize, ending: &[u8]) -> Vec<u8> {
    record_at(index, RECORD_TIME, ending)
}

fn compact_record(index: usize, time: &str) -> String {
    format!(r#"{{"time":"{time}","model":"m{index:06}"}}"#)
}

fn large_records(bytes: usize, ending: &[u8]) -> Vec<u8> {
    let record_count = bytes / RECORD_BYTES;
    assert_eq!(record_count * RECORD_BYTES, bytes);
    let mut data = Vec::with_capacity(bytes);
    for index in 0..record_count {
        data.extend(record(index, ending));
    }
    data
}

fn pad_window(prefix: &[u8], suffix: &[u8]) -> Vec<u8> {
    let window_bytes = UM_MAX_READ_BYTES as usize;
    assert!(prefix.len() + suffix.len() <= window_bytes);
    let mut window = Vec::with_capacity(window_bytes);
    window.extend_from_slice(prefix);
    window.resize(window_bytes - suffix.len(), b'\n');
    window.extend_from_slice(suffix);
    assert_eq!(window.len(), window_bytes);
    window
}

fn write_tail_file(
    temp: &TempDataDir,
    prefix_len: u64,
    byte_before_window: u8,
    window: &[u8],
) -> PathBuf {
    assert_eq!(window.len() as u64, UM_MAX_READ_BYTES);
    let path = temp.path().join("usage-chat2api.jsonl");
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&path)
        .expect("create ledger");
    file.set_len(prefix_len).expect("create sparse prefix");
    if prefix_len > 0 {
        file.seek(SeekFrom::Start(prefix_len - 1))
            .expect("seek before window");
        file.write_all(&[byte_before_window])
            .expect("write byte before window");
    }
    file.seek(SeekFrom::Start(prefix_len))
        .expect("seek to window");
    file.write_all(window).expect("write tail window");
    path
}

#[test]
fn tail_window_keeps_first_complete_record_at_line_start() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let prefix_len = 4096;
    let window = large_records(UM_MAX_READ_BYTES as usize, b"\n");
    let path = write_tail_file(&temp, prefix_len, b'\n', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(read.events.len(), UM_MAX_READ_BYTES as usize / RECORD_BYTES);
    assert_eq!(
        read.events.first().map(|event| event.model.as_str()),
        Some("m000000")
    );
    assert_eq!(
        read.events.last().map(|event| event.model.as_str()),
        Some("m131071")
    );
}

#[test]
fn tail_window_keeps_first_complete_record_at_crlf_line_start() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = record(0, b"\r\n");
    body.extend(record(1, b"\r\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 4096, b'\n', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000000", "m000001"]
    );
}

#[test]
fn tail_window_drops_a_partial_line_with_a_json_suffix() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = record(0, b"\n");
    body.extend(record(1, b"\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 4096, b'x', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000001"]
    );
}

#[test]
fn tail_window_drops_a_partial_utf8_character() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = record_sized_at(0, RECORD_TIME, RECORD_BYTES, b"\n", &[0xb8, 0xad]);
    body.extend(record(1, b"\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 4096, 0xe4, &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000001"]
    );
}

#[test]
fn tail_window_starting_on_lf_keeps_the_following_records() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = vec![b'\n'];
    body.extend(record(0, b"\n"));
    body.extend(record(1, b"\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 4096, b'}', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000000", "m000001"]
    );
}

#[test]
fn tail_window_starting_on_crlf_lf_keeps_the_following_records() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = vec![b'\n'];
    body.extend(record(0, b"\r\n"));
    body.extend(record(1, b"\r\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 4096, b'\r', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000000", "m000001"]
    );
}

#[test]
fn exact_full_window_is_not_truncated_and_keeps_complete_records() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = record(0, b"\n");
    body.extend(record(1, b"\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 0, 0, &window);

    let read = read_ledger(&path);

    assert!(!read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000000", "m000001"]
    );
}

#[test]
fn real_bad_line_is_reported_without_losing_complete_records() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let mut body = record_sized_at(0, RECORD_TIME, RECORD_BYTES, b"\n", b"not-json:");
    body.extend(record(1, b"\n"));
    let window = pad_window(&body, &[]);
    let path = write_tail_file(&temp, 4096, b'\n', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert_eq!(
        read.errors,
        vec![json!({"type": "malformed_lines", "bad_lines": 1})]
    );
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000001"]
    );
}

#[test]
fn terminal_record_without_newline_is_kept() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let terminal = record_sized_at(1, RECORD_TIME, RECORD_BYTES, b"", &[]);
    let window = pad_window(&record(0, b"\n"), &terminal);
    let path = write_tail_file(&temp, 4096, b'\n', &window);

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000000", "m000001"]
    );
}

#[test]
fn ledger_records_remain_sorted_by_time() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let path = temp.path().join("usage-chat2api.jsonl");
    let mut ledger = Vec::new();
    ledger.extend(record_at(0, "2026-12-16T00:00:02+08:00", b"\n"));
    ledger.extend(record_at(1, "2026-12-16T00:00:01+08:00", b"\n"));
    ledger.extend(record_at(2, "2026-12-16T00:00:03+08:00", b"\n"));
    fs::write(&path, ledger).expect("write ledger");

    let read = read_ledger(&path);

    assert!(!read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.model.as_str())
            .collect::<Vec<_>>(),
        vec!["m000001", "m000000", "m000002"]
    );
}

#[test]
fn small_ledgers_do_not_reserve_the_full_event_window() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let path = temp.path().join("usage-chat2api.jsonl");
    for count in [0, 5] {
        fs::write(&path, "{}\n".repeat(count)).expect("write ledger");
        let read = read_ledger(&path);
        assert!(read.trusted && read.errors.is_empty() && !read.truncated);
        assert_eq!(read.events.len(), count);
        assert!(
            read.events.capacity() < UM_LEDGER_RECORD_LIMIT / 10,
            "{count} records reserved space for {} events",
            read.events.capacity()
        );
    }
}

#[test]
fn record_limit_is_inclusive_and_excess_marks_truncated() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let path = temp.path().join("usage-chat2api.jsonl");
    let mut ledger = String::with_capacity(UM_LEDGER_RECORD_LIMIT * 3);
    for _ in 0..UM_LEDGER_RECORD_LIMIT {
        ledger.push_str("{}\n");
    }
    fs::write(&path, ledger).expect("write ledger");

    let read = read_ledger(&path);

    assert!(!read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(read.events.len(), UM_LEDGER_RECORD_LIMIT);

    let mut file = OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open ledger");
    file.write_all(b"{\"model\":\"m-over-limit\"}\n")
        .expect("append ledger");

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(read.events.len(), UM_LEDGER_RECORD_LIMIT);
    assert_eq!(
        read.events.last().map(|event| event.model.as_str()),
        Some("m-over-limit")
    );
}

#[test]
fn malformed_empty_and_non_object_lines_do_not_consume_record_limit() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let path = temp.path().join("usage-chat2api.jsonl");
    let mut ledger = String::new();
    ledger.push_str("not-json-before\n\nnull\n[]\n");
    for index in 0..(UM_LEDGER_RECORD_LIMIT / 2) {
        ledger.push_str(&compact_record(index, RECORD_TIME));
        ledger.push('\n');
    }
    ledger.push_str("not-json-middle\n\n\"not-an-object\"\n");
    for index in (UM_LEDGER_RECORD_LIMIT / 2)..UM_LEDGER_RECORD_LIMIT {
        ledger.push_str(&compact_record(index, RECORD_TIME));
        ledger.push('\n');
    }
    ledger.push_str("not-json-after\n\n42\n");
    fs::write(&path, ledger).expect("write ledger");

    let read = read_ledger(&path);

    assert!(!read.truncated);
    assert_eq!(
        read.errors,
        vec![json!({"type": "malformed_lines", "bad_lines": 7})]
    );
    assert_eq!(read.events.len(), UM_LEDGER_RECORD_LIMIT);
    assert_eq!(
        read.events.first().map(|event| event.model.as_str()),
        Some("m000000")
    );
    assert_eq!(
        read.events.last().map(|event| event.model.as_str()),
        Some("m199999")
    );
}

#[test]
fn record_limit_keeps_physical_tail_then_sorts_stably_by_time() {
    let temp = TempDataDir::new("um-ledger-tail-").expect("temp dir");
    let path = temp.path().join("usage-chat2api.jsonl");
    let mut ledger = String::new();
    ledger.push_str(&compact_record(0, "2026-12-16T00:00:03+08:00"));
    ledger.push('\n');
    for index in 1..UM_LEDGER_RECORD_LIMIT {
        ledger.push_str(&compact_record(index, "2026-12-16T00:00:02+08:00"));
        ledger.push('\n');
    }
    ledger.push_str(&compact_record(
        UM_LEDGER_RECORD_LIMIT,
        "2026-12-16T00:00:01+08:00",
    ));
    ledger.push('\n');
    fs::write(&path, ledger).expect("write ledger");

    let read = read_ledger(&path);

    assert!(read.truncated);
    assert!(read.errors.is_empty());
    assert_eq!(read.events.len(), UM_LEDGER_RECORD_LIMIT);
    assert_eq!(
        read.events.first().map(|event| event.model.as_str()),
        Some("m200000")
    );
    for (position, event) in read.events.iter().enumerate().skip(1) {
        assert_eq!(event.model, format!("m{position:06}"));
    }
    assert!(read.events[0].ms < read.events[1].ms);
}
