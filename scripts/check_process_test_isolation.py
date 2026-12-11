#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Guard process/port tests against the machine's unrelated processes.

A test that names a generic interpreter (`pwsh.exe`, `python.exe`) as the managed
process matches every unrelated shell on the machine. When those shells have an
unreadable command line the runtime refuses to stop anything, so the test fails for
a reason unrelated to the code. The fix is an isolated process name copied from the
interpreter for the test's own dummy service.

Exit codes: 0 clean; 1 rule violated.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TESTS = ROOT / "rust" / "crates"

GENERIC_PROCESS_NAMES = ("pwsh.exe", "powershell.exe", "python.exe", "python3")
DESCRIPTOR_KEYS = ("ProcessName", "StopProcessName", "OwnerProcessName")


def main() -> int:
    problems: list[str] = []
    for path in sorted(TESTS.glob("*/tests/*.rs")):
        source = path.read_text(encoding="utf-8")
        relative = path.relative_to(ROOT)
        for key in DESCRIPTOR_KEYS:
            for name in GENERIC_PROCESS_NAMES:
                pattern = rf"\b{key}\s*=\s*['\"]{re.escape(name)}['\"]"
                match = re.search(pattern, source)
                if match is None:
                    continue
                line = source.count("\n", 0, match.start()) + 1
                problems.append(
                    f"{relative}:{line}: {key} 用了通用进程名 {name}；"
                    "进程测试改用隔离的 dummy-pwsh.exe"
                )

    if problems:
        print("process test isolation violated:", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        print(
            "规则见 CODING_STANDARDS.md §桌面测试；真实运行时测试用隔离的 dummy 进程名。",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
