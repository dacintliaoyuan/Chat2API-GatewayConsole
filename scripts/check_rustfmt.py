#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Verify `rustfmt` formatting on modified Rust files only.

Uses `rustfmt --edition 2021` over each file's stdin so untouched modules and
child submodules are never reformatted or flagged.

Exit codes: 0 clean (or skipped when rustfmt is unavailable); 1 format drift.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _git_lines(args: list[str], cwd: Path = ROOT) -> list[str] | None:
    proc = subprocess.run(
        ["git", *args],
        cwd=cwd,
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        return None
    return [line.strip() for line in proc.stdout.splitlines() if line.strip()]


def collect_changed_rs_files(
    since: str | None = None,
    cwd: Path = ROOT,
    all_crates: bool = False,
) -> list[Path]:
    names: set[str] = set()
    if since is not None:
        diff = _git_lines(["diff", "--name-only", "--diff-filter=ACMR", f"{since}...HEAD"], cwd)
        if diff:
            names.update(diff)
    else:
        for cmd in (
            ["diff", "--cached", "--name-only", "--diff-filter=ACMR"],
            ["diff", "--name-only", "--diff-filter=ACMR"],
            ["ls-files", "--others", "--exclude-standard"],
        ):
            out = _git_lines(cmd, cwd)
            if out:
                names.update(out)
        if not names:
            base_ref = os.environ.get("GITHUB_BASE_REF", "").strip()
            if base_ref:
                diff = _git_lines(
                    ["diff", "--name-only", "--diff-filter=ACMR", f"origin/{base_ref}...HEAD"],
                    cwd,
                )
                if diff:
                    names.update(diff)
    result = []
    for name in sorted(names):
        if not name.endswith(".rs"):
            continue
        if not all_crates and not name.startswith("desktop/"):
            continue
        path = cwd / name
        if path.is_file():
            result.append(path)
    return result


def check_files(files: list[Path], rustfmt: str) -> tuple[int, list[str]]:
    if not files:
        return 0, []
    problems: list[str] = []
    for path in files:
        try:
            source = path.read_text(encoding="utf-8")
        except OSError as error:
            problems.append(f"{path}: 无法读取（{error}）")
            continue
        # Pass the single file via stdin so stable rustfmt never resolves or
        # descends into sibling `mod ...;` child files.
        proc = subprocess.run(
            [rustfmt, "--edition", "2021"],
            input=source,
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        if proc.returncode != 0:
            detail = (proc.stderr or proc.stdout).strip()
            problems.append(f"{path}: rustfmt 失败：{detail}")
            continue
        if proc.stdout.replace("\r\n", "\n") != source.replace("\r\n", "\n"):
            problems.append(str(path))
    if problems:
        return 1, problems
    return 0, []


def main(argv: list[str]) -> int:
    since = None
    require_tool = False
    all_crates = False
    args = list(argv[1:])
    while args:
        arg = args.pop(0)
        if arg == "--since" and args:
            since = args.pop(0)
        elif arg == "--require-rustfmt":
            require_tool = True
        elif arg == "--all-crates":
            all_crates = True
        else:
            print(
                "usage: check_rustfmt.py [--since REV] [--require-rustfmt] [--all-crates]",
                file=sys.stderr,
            )
            return 1

    files = collect_changed_rs_files(since=since, all_crates=all_crates)
    if not files:
        return 0

    rustfmt = shutil.which("rustfmt")
    if rustfmt is None:
        if require_tool:
            print("check_rustfmt.py: rustfmt 未安装", file=sys.stderr)
            return 1
        print("SKIP rustfmt: 未找到 rustfmt，跳过变动 Rust 文件格式检查")
        return 0

    code, failed = check_files(files, rustfmt)
    if code != 0:
        print("以下改动 Rust 文件未按 rustfmt 格式化：", file=sys.stderr)
        for item in failed:
            print(f"  {item}", file=sys.stderr)
        rel_paths = []
        for item in failed:
            candidate = Path(item)
            if candidate.is_file():
                try:
                    rel_paths.append(str(candidate.relative_to(ROOT)).replace("\\", "/"))
                except ValueError:
                    rel_paths.append(item)
        if rel_paths:
            print(
                f"请只格式化上述文件（勿波及未改动子模块）：rustfmt --edition 2021 {' '.join(rel_paths)}",
                file=sys.stderr,
            )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
