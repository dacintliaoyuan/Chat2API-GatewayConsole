"""把测试摘要与错误位置保存为结构化记录。不会复制命令、日志正文或环境变量。"""

import codecs
from datetime import datetime, timezone
import json
import re


RUST = re.compile(r"test result: (\w+)\. (\d+) passed; (\d+) failed; (\d+) ignored;")
PYTHON = re.compile(r"^Ran (\d+) tests?(?: in |$)")
RESULT = re.compile(r"^(OK|FAILED)(?: \(([^)]*)\))?$")
ANSI = re.compile(r"\x1b\[[\d;]*[a-zA-Z]")
LOCATION = re.compile(r"(?:^|panicked at |--> )((?:src|tests|crates)/[\w/.-]+\.rs:\d+(?::\d+)?)")
SECRETS = re.compile(r"(?i)(?:gh[pousr]_|github_pat_|sk-|eyJ[\w-]+\.|(?:token|password|secret|key)[=:])")


def error_location(line):
    if name := re.match(r"^(?:FAIL|ERROR): (test_[A-Za-z0-9_]{1,96})(?: |$)", line):
        return name[1]
    if error := re.match(r"^error\[(E\d{4})\]", line):
        return error[1]
    if path := LOCATION.search(line.replace("\\", "/")):
        if len(path[1]) <= 160 and ".." not in path[1] and not SECRETS.search(path[1]):
            return path[1]
    if test := re.fullmatch(r"test ([\w:]{1,128}) \.\.\. FAILED", line):
        return test[1]
    return None


def log_summary(path):
    """读取日志和同名 .exit。仅有某个测试套件的成功行不能代表整个命令成功。"""
    exit_path = path.with_name(path.name + ".exit")
    code = None
    if exit_path.is_file():
        data = exit_path.read_bytes()
        raw = data.decode("utf-16" if data.startswith(codecs.BOM_UTF16_LE) else "utf-8-sig").strip()
        if not re.fullmatch(r"-?\d{1,10}", raw):
            raise ValueError("退出码文件不合法")
        code = int(raw)
    passed = failed = ignored = suites = 0
    pending = None
    rust_running = incomplete = broken = False
    errors = []
    with path.open("rb") as source:
        encoding = "utf-16" if source.read(2) == codecs.BOM_UTF16_LE else "utf-8-sig"
    with path.open(encoding=encoding, errors="replace") as source:
        for raw in source:
            line = ANSI.sub("", raw).strip()
            if len(errors) < 12 and (detail := error_location(line)) and detail not in errors:
                errors.append(detail)
            if re.fullmatch(r"running \d+ tests?", line):
                incomplete |= rust_running
                rust_running = True
            elif rust := RUST.search(line):
                rust_running = False
                suites += 1
                passed += int(rust[2])
                failed += int(rust[3])
                ignored += int(rust[4])
                broken |= rust[1] != "ok"
            elif count := PYTHON.match(line):
                incomplete |= pending is not None
                pending = int(count[1])
            elif pending is not None and (end := RESULT.fullmatch(line)):
                fields = dict(re.findall(r"([\w ]+)=(\d+)", end[2] or ""))
                fields = {k.strip(): int(v) for k, v in fields.items()}
                bad = sum(fields.get(k, 0) for k in ("failures", "errors", "unexpected successes"))
                skip = sum(fields.get(k, 0) for k in ("skipped", "expected failures"))
                broken |= end[1] == "FAILED"
                passed += max(0, pending - bad - skip)
                failed += bad
                ignored += skip
                suites += 1
                pending = None
            elif line.startswith(("error[E", "error: could not compile", "FAILED (", "FAIL: ", "ERROR: ")):
                broken = True
    if failed or broken or code:
        status = "failed"
    elif not suites or incomplete or rust_running or pending is not None or not passed:
        status = "unknown"
    else:
        status = "passed" if code == 0 else "unconfirmed"
    return dict(status=status, exit=code, suites=suites, passed=passed, failed=failed,
                ignored=ignored, errors=errors)


def save(root, name, report):
    if not re.fullmatch("[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}", name) or re.fullmatch(
            "(?i)con|prn|aux|nul|com[0-9]|lpt[0-9]", name):
        raise ValueError("进度名只允许字母、数字、连字符和下划线，不能使用设备名")
    folder = root
    for part in ("tmp", "agent-work"):
        folder = folder / part
        if folder.is_symlink() or folder.resolve() != folder:
            raise ValueError("进度目录不可通过链接或联接点跳转")
        folder.mkdir(exist_ok=True)
    # 绝对路径、Git 分支和票号是自由文本。持久记录仅留提交、状态与计数。
    fields = ("head", "dirty", "locked", "delivery", "cleanup", "ignored", "files", "current", "busy")
    rows = [{key: row[key] for key in fields if key in row} for row in report["worktrees"]]
    logs = [{k: v for k, v in result.items() if k != "errors"} for result in report["logs"]]
    with (folder / f"{name}.json").open("x", encoding="utf-8") as output:
        json.dump({"time": datetime.now(timezone.utc).isoformat(), "worktrees": rows, "logs": logs},
                  output, ensure_ascii=False, indent=2)
        output.write("\n")
