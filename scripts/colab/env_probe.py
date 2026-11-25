#!/usr/bin/env python3
"""Report the Colab VM environment used by ``scripts/check-colab.sh``.

Read-only: prints CPU, memory, disk, OS and toolchain versions. It never reads
repository state, credentials or user data.
"""
from __future__ import annotations

import shutil
import subprocess
import sys


def run(label: str, command: list[str]) -> None:
    print(f"== {label}")
    try:
        result = subprocess.run(command, capture_output=True, text=True,
                                timeout=60)
    except (OSError, subprocess.TimeoutExpired) as error:
        print(f"unavailable: {error}")
        return
    output = (result.stdout + result.stderr).strip()
    print(output or "(no output)")
    print(f"exit={result.returncode}")


def main() -> int:
    run("uname", ["uname", "-a"])
    run("os-release", ["bash", "-c", "cat /etc/os-release"])
    run("cpu", ["nproc"])
    run("memory", ["bash", "-c", "free -h"])
    run("disk", ["bash", "-c", "df -h /content"])
    run("python", ["python3", "--version"])
    run("node", ["node", "--version"])
    run("npm", ["npm", "--version"])
    run("cargo", ["cargo", "--version"])
    run("rustc", ["rustc", "--version"])
    run("git", ["git", "--version"])
    run("uv", ["uv", "--version"])
    run("cc", ["cc", "--version"])
    run("gcc", ["gcc", "--version"])
    run("make", ["make", "--version"])
    print("== tool paths")
    for tool in ("python3", "node", "npm", "cargo", "rustc", "git", "uv",
                 "cc", "gcc", "make"):
        print(f"{tool}: {shutil.which(tool) or 'missing'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
