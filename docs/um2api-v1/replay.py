"""把调查用单变量修改或读面反例应用到独立的 Git 归档，原工作树与构建缓存不变。"""

import argparse
from io import BytesIO
import os
from pathlib import Path
import subprocess
import tempfile
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
# 限定调查版本。两种对照与计量断言都针对同一个 Rust 文件树。
REVISION = "204e6360ea1378c9b459b4ce5b8f46dd3954b4ed"
TREE = "ab214cc931593eb18f1fe948d75809b3cbda1910"
RETRY_PROBE = r'''
#[test]
fn investigation_205_known_retry_cost_is_visible_everywhere() {
    let dir = temp();
    let file = ledger(&dir);
    let rows = fs::read_to_string(&file).unwrap();
    fs::write(&file, rows.lines().take(2).collect::<Vec<_>>().join("\n")).unwrap();
    let today = um_today(&file, now());
    let payload = desktop_requests(&file, "today", None, "all", "", None, 60, now()).unwrap();
    let row = &payload["page"]["rows"][0];
    let bucket = payload["buckets"].as_array().unwrap().iter()
        .find(|b| b["requests"]["value"] == 1).unwrap();
    let totals = json!({
        "today": today["today"]["tokens"]["total"]["value"],
        "row": row["input"]["value"].as_i64().unwrap() + row["output"]["value"].as_i64().unwrap(),
        "summary": payload["summary"]["tokens"]["total"]["value"],
        "bucket": bucket["tokens"]["value"],
    });
    assert_eq!(row["retries"].as_array().unwrap().len(), 1);
    assert_eq!(payload["summary"]["requests"]["recorded"]["value"], 1);
    assert_eq!(totals, json!({"today":125,"row":125,"summary":125,"bucket":125}));
}
'''


def replace_once(path, before, after):
    source = path.read_bytes()
    if source.count(before) != 1:
        raise ValueError(f"{path.name} 找不到唯一实验位置")
    path.write_bytes(source.replace(before, after))


def prepare(case):
    tree = subprocess.check_output(["git", "rev-parse", REVISION + ":rust"], cwd=ROOT, text=True)
    if tree.strip() != TREE:
        raise RuntimeError("Rust 源码与调查起点不符")
    base = ROOT / "tmp/um2api-phase2"
    base.mkdir(exist_ok=True, parents=True)
    work = Path(tempfile.mkdtemp(prefix=case + "-", dir=base))
    print("实验目录", work, flush=True)
    archive = subprocess.check_output(["git", "archive", "--format=zip", REVISION, "rust"], cwd=ROOT)
    with ZipFile(BytesIO(archive)) as source:
        source.extractall(work)
    crates = work / "rust/crates"
    if case == "retry":
        with (crates / "console/tests/local_um.rs").open("ab") as test:
            test.write(RETRY_PROBE.encode())
    elif case == "watcher10":
        timeout = b"clone.set_read_timeout(Some(Duration::from_millis(100)))"
        replace_once(crates / "gateway/src/chat.rs", timeout, timeout.replace(b"100", b"10"))
    elif case in ("fin", "fin-timing", "fin-utc"):
        branch = b"RouteOutcome::Written { close } => {"
        action = (b'\n                if close && path == "/v1/chat/completions" { '
                  b'stream.shutdown(std::net::Shutdown::Write).expect("loopback shutdown"); }')
        replace_once(crates / "gateway/src/server.rs", branch, branch + action)
        if case in ("fin-timing", "fin-utc"):
            # 对照探针只输出耗时，不输出请求或账本内容。日志本身也会扰动时序。
            ledger = crates / "gateway/src/ledger.rs"
            stamp = b"Local::now().to_rfc3339_opts(SecondsFormat::Secs, false)"
            replace_once(ledger, stamp, b"stamp")
            start = b"let mut row = json!({"
            replace_once(ledger, start, b"""let before = Instant::now();
        let moment = Local::now();
        let stamp_start = Instant::now();
        let stamp = moment.to_rfc3339_opts(SecondsFormat::Secs, false);
        let row_start = Instant::now();
        """ + start)
            write = b"let result = (|| -> std::io::Result<()> {"
            replace_once(ledger, write, b"let io_start = Instant::now();\n        " + write)
            done = b"if result.is_err() {"
            replace_once(ledger, done, b"""let end = Instant::now();
        eprintln!("fixture_us {} {} {} {}", (stamp_start-before).as_micros(),
            (row_start-stamp_start).as_micros(), (io_start-row_start).as_micros(),
            (end-io_start).as_micros());
        """ + done)
            if case == "fin-utc":
                # 只为区分读时钟和转换本地时区的成本。时间表示有差异，不能作发行构建。
                replace_once(ledger, b"use chrono::{Local, SecondsFormat};",
                             b"use chrono::{Utc, SecondsFormat};")
                replace_once(ledger, b"let moment = Local::now();", b"let moment = Utc::now();")
    return work


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=("baseline", "watcher10", "fin", "fin-timing", "fin-utc", "retry"))
    args = parser.parse_args()
    work = prepare(args.case)
    flags = ["--locked", "-j", "2", "--manifest-path", "rust/Cargo.toml", "--target-dir", "target"]
    if args.case == "retry":
        command = ["cargo", "test", *flags, "-p", "um-console", "--test", "local_um",
                   "--", "investigation_205_known_retry_cost_is_visible_everywhere", "--exact"]
    else:
        command = ["cargo", "build", *flags, "--release", "-p", "um-gateway",
                   "--bin", "um-gateway-candidate"]
    result = subprocess.run(command, cwd=work, env=dict(os.environ, CARGO_INCREMENTAL="0"))
    if not result.returncode and args.case != "retry":
        print("供 --gateway 使用", work / "target/release/um-gateway-candidate.exe")
    return result.returncode


if __name__ == "__main__":
    raise SystemExit(main())
