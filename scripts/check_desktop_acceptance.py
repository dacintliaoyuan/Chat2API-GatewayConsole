"""按 Cargo 报告的独立测试二进制核对桌面验收，保留各组结果和退出码。"""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import sys

if __package__:
    from .check_desktop_native import verify_port_free
else:
    from check_desktop_native import verify_port_free

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "desktop"
MATRIX = DESKTOP / "acceptance"
GATEWAY_PORTS = (7997, 7998, 7999)

CASE = re.compile(r"^test ([\w:]+) \.\.\. (ok|ignored|FAILED)(?:, .*)?$", re.MULTILINE)


TOTAL = re.compile(
    r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;",
    re.MULTILINE,
)


def suite_result(name, output, exit_code):
    result = {"suite": name, "exit": exit_code, "passed": [], "failed": [], "ignored": []}
    for case, state in CASE.findall(output):
        key = {"ok": "passed", "FAILED": "failed", "ignored": "ignored"}[state]
        result[key].append(f"{name}::{case}")
    counts = tuple(len(result[key]) for key in ("passed", "failed", "ignored"))
    names = result["passed"] + result["failed"] + result["ignored"]
    totals = [tuple(map(int, row)) for row in TOTAL.findall(output)]
    result["complete"] = totals == [counts] and len(names) == len(set(names))
    return result


def reconcile(suites, targets):
    passed = {case for suite in suites for case in suite["passed"]}
    reasons = {case: key for s in suites for key in ("ignored", "failed") for case in s[key]}
    missing = sorted(targets.keys() - passed)
    unmet = [
        {"case": case, "stories": targets[case], "reason": reasons.get(case, "missing")}
        for case in missing
    ]
    bad = [s["suite"] for s in suites if s["exit"] or not s["complete"] or s["failed"]]
    return {
        "suites": suites,
        "passed": len(passed),
        "failed": sum(len(s["failed"]) for s in suites),
        "ignored": sum(len(s["ignored"]) for s in suites),
        "expected_cases": sum(bool(ids) for ids in targets.values()),
        "extra_cases": [name for name, ids in targets.items() if not ids],
        "missing_cases": missing,
        "unmet": unmet,
        "bad_suites": bad,
        "test_exit": int(not targets or bool(missing or bad)),
    }


def targets_for(mode, windows):
    platform = json.loads((MATRIX / "platform-cases.json").read_text(encoding="utf-8"))
    if mode == "gateway":
        return {case: [] for case in platform["gateway"]}
    stories = json.loads((MATRIX / "178-matrix.json").read_text(encoding="utf-8"))["stories"]
    targets = {}
    for story in stories:
        for case in story["automation"]:
            if mode == "full" or case.startswith("acceptance_178::"):
                targets.setdefault(case, []).append(story["id"])
    if not targets:
        raise ValueError("未找到用户故事的验收用例")
    if mode == "full" and windows:
        for case in platform["windows"]:
            targets.setdefault(case, [])
    return targets


def binaries(messages):
    """只使用本次构建返回的可执行文件，避免误跑旧目标目录中的测试。"""
    result = {}
    for item in messages:
        if (item["reason"] != "compiler-artifact" or not item["executable"]
                or not item["profile"]["test"]
                or Path(item["manifest_path"]).resolve() != DESKTOP / "Cargo.toml"):
            continue
        target = item["target"]
        if target["kind"] not in (["lib"], ["test"]):
            raise ValueError(f"无法识别测试类型 {target['kind']}")
        name = "lib" if "lib" in target["kind"] else target["name"]
        if name in result:
            raise ValueError(f"重复的测试套件 {name}")
        result[name] = item["executable"]
    if not result:
        raise ValueError("Cargo 没有返回桌面测试二进制")
    return result


def run_suite(name, command, log):
    """每个进程各自捕获 stdout。stderr 只供诊断，不能提供通过证据。"""
    run = subprocess.run(command, cwd=DESKTOP, capture_output=True, encoding="utf-8", errors="replace")
    result = suite_result(name, run.stdout, run.returncode)
    print(f"== {name} (exit {run.returncode})", run.stdout, run.stderr, sep="\n", file=log, flush=True)
    return result


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, encoding="utf-8").strip()


def time_now():
    return datetime.now(timezone.utc).isoformat()


def prepare_environment(mode):
    gateway = os.environ.get("UM_DESKTOP_REAL_GATEWAY", "")
    for name in list(os.environ):
        if name.upper().startswith(("UM_", "CHAT2API_")):
            del os.environ[name]
    if mode == "gateway":
        if not Path(gateway).is_file():
            raise ValueError("UM_DESKTOP_REAL_GATEWAY 需要指向本次构建的隔离网关")
        os.environ["UM_DESKTOP_REAL_GATEWAY"] = str(Path(gateway).resolve())
        for port in GATEWAY_PORTS:
            try:
                verify_port_free(port)
            except OSError as error:
                raise ValueError(f"测试端口 {port} 不可用，保留已有实例") from error
    os.environ.update(CARGO_INCREMENTAL="0", CARGO_PROFILE_TEST_DEBUG="0", CARGO_PROFILE_DEV_DEBUG="0")


def verify_released_ports(record, ports):
    record["rebound_ports"] = []
    for port in ports:
        try:
            verify_port_free(port)
        except OSError as error:
            record["test_exit"] = record["test_exit"] or 1
            raise ValueError(f"网关测试退出后端口 {port} 无法重新绑定，请核对占用者") from error
        record["rebound_ports"].append(port)


def run_tests(args, record, log):
    subprocess.run([sys.executable, "-X", "utf8", "scripts/check_desktop_clipboard.py"],
                   cwd=ROOT, check=True)
    prepare_environment(args.mode)
    targets = targets_for(args.mode, windows=os.name == "nt")
    select = {"headless": ["--test", "acceptance_178"], "full": ["--lib", "--tests"],
              "gateway": ["--test", "gateway"]}[args.mode]
    cargo = ["cargo", "test", "-j", "2", "--manifest-path", "desktop/Cargo.toml",
             "--target-dir", str(args.target_dir), "--locked", *select,
             "--no-run", "--message-format=json-render-diagnostics"]
    record["command"] = subprocess.list2cmdline(cargo)
    build = subprocess.run(cargo, cwd=ROOT, stdout=subprocess.PIPE, encoding="utf-8", check=True)
    tests = binaries(json.loads(line) for line in build.stdout.splitlines())
    flags = ["--color", "never", "--format", "pretty"]
    if args.mode == "gateway":
        flags.extend(["--ignored", "--test-threads=1"])
    results = []
    for name, binary in sorted(tests.items()):
        print(f"== {name}", flush=True)
        start = log.tell()
        suite = run_suite(name, [binary, *flags], log)
        results.append(suite)
        if suite["exit"] or suite["failed"] or not suite["complete"]:
            log.seek(start)
            print(log.read(), flush=True)
        else:
            print(f"通过 {len(suite['passed'])}，忽略 {len(suite['ignored'])}", flush=True)
    record.update(reconcile(results, targets))
    for miss in record["unmet"]:
        origin = f"故事 {miss['stories']}" if miss["stories"] else "平台专项"
        print(f"{origin} {miss['case']} — {miss['reason']}", file=sys.stderr)
    if args.mode == "gateway":
        verify_released_ports(record, GATEWAY_PORTS)


def markdown_report(mode, record):
    """CI 只公开套件、用例和退出码。进程输出留在测试日志中。"""
    lines = [
        f"### 桌面验收 · {mode}",
        f"通过 {record.get('passed', 0)} · 失败 {record.get('failed', 0)} · "
        f"忽略 {record.get('ignored', 0)} · 缺项 {len(record.get('missing_cases', []))}",
        "",
    ]
    if not record.get("suites"):
        return lines[0] + "\n\n未取得测试程序的结果，请检查构建与运行日志。\n"
    if "rebound_ports" in record:
        lines.append(f"退出后重新绑定成功的端口：{record['rebound_ports']}")
        if record["rebound_ports"] != list(GATEWAY_PORTS):
            lines.append("端口复核未通过，请检查占用者。")
    for item in record["unmet"]:
        source = "故事 " + "、".join(map(str, item["stories"])) if item["stories"] else "平台专项"
        lines.append(f"- {source} · `{item['case']}` · {item['reason']}")
    lines.extend(["", "| 套件 | 退出码 | 通过 | 失败 | 忽略 | 记录完整 |", "|---|---:|---:|---:|---:|---|"])
    for suite in record["suites"]:
        lines.append(f"| `{suite['suite']}` | {suite['exit']} | {len(suite['passed'])} | "
                     f"{len(suite['failed'])} | {len(suite['ignored'])} | "
                     f"{'是' if suite['complete'] else '否'} |")
    lines.extend(["", "<details><summary>逐项结果</summary>", ""])
    for suite in record["suites"]:
        for key in ("failed", "ignored", "passed"):
            lines.extend(f"- {key} · `{name}`" for name in suite[key])
    return "\n".join(lines + ["", "</details>", ""])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=("headless", "full", "gateway"), required=True)
    parser.add_argument("--evidence-root", type=Path, default=ROOT / "tmp/desktop-178")
    parser.add_argument("--target-dir", type=Path)
    args = parser.parse_args()
    root = args.evidence_root.resolve()
    root.mkdir(parents=True, exist_ok=True)
    args.target_dir = (args.target_dir or root / "cargo").resolve()
    path = root / f"{args.mode}-summary.json"
    tests_log = root / f"{args.mode}-test.log"
    line_log = root / f"{args.mode}-line-endings.log"
    record = {
        "ticket": 200, "parent": 178, "mode": args.mode.title(), "started_utc": time_now(),
        "branch": git("branch", "--show-current"), "head": git("rev-parse", "HEAD"),
        "short_head": git("rev-parse", "--short", "HEAD"),
        "working_tree_modified": bool(git("status", "--porcelain")),
        "repository": str(ROOT), "evidence_root": str(root), "cargo_target_dir": str(args.target_dir),
        "test_log": str(tests_log), "line_endings_log": str(line_log),
        "interactive_ui_started": False, "production_services_touched": False,
        "real_accounts_touched": False, "real_registry_touched": False,
        "test_exit": 1,
    }
    path.write_text(json.dumps(record, indent=2), encoding="utf-8")
    try:
        with tests_log.open("w+", encoding="utf-8") as log:
            run_tests(args, record, log)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        record["error"] = str(error)
        print(error, file=sys.stderr)
    with line_log.open("w", encoding="utf-8") as log:
        check = subprocess.run([sys.executable, "-X", "utf8", "scripts/check_line_endings.py"],
                               cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
    if check.returncode:
        print(line_log.read_text(encoding="utf-8"), file=sys.stderr)
    record.update(line_endings_exit=check.returncode, finished_utc=time_now())
    path.write_text(json.dumps(record, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{args.mode} · {record['short_head']} · 通过 {record.get('passed', 0)}，"
          f"失败 {record.get('failed', 0)}，忽略 {record.get('ignored', 0)} · {path}")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
            summary.write(markdown_report(args.mode, record))
    return record["test_exit"] or check.returncode


if __name__ == "__main__":
    sys.exit(main())
