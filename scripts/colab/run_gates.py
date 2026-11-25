#!/usr/bin/env python3
"""Run the supplementary Linux gates on a disposable Colab VM.

Sent by ``scripts/check-colab.sh`` through ``colab run`` (gates/repeat) or
``colab exec --env`` (probe). Everything is cloned into ``/content/repo``; the
evidence tarball is written to ``/content/evidence.tar.gz`` for
``colab download``.

The VM is disposable. This script never reads local credentials, production data
or the user's ``data/``, ``profile/`` or token files.
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import time
from datetime import datetime, timezone
from pathlib import Path

CONTENT = Path("/content")
REPO = CONTENT / "repo"
VENV = CONTENT / "venv"
VENV_PY = VENV / "bin" / "python"
EVIDENCE = CONTENT / "evidence"
TARBALL = CONTENT / "evidence.tar.gz"
DEFAULT_REPO = "https://github.com/dacintliaoyuan/Chat2API-GatewayConsole.git"

# These freshness checks need machine-local state that a fresh clone never has:
# the committed fixtures were generated with the local share secret key, and the
# docs hash depends on the local generator run. They stay on the machine that
# owns that state; the rest of the suite runs here.
EXCLUDED_SUITE_MODULES = frozenset({
    "test_rust_contract_fixture",
    "test_rust_store_fixture",
})


def run(name: str, command: list[str], *, cwd: Path | None = None,
        env: dict[str, str] | None = None) -> dict[str, object]:
    command = [str(part) for part in command]
    print(f"\n== {name}", flush=True)
    print("$ " + " ".join(command), flush=True)
    started = time.monotonic()
    code = 0
    try:
        process = subprocess.Popen(command, cwd=str(cwd) if cwd else None,
                                   env=env, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True,
                                   bufsize=1)
    except FileNotFoundError as error:
        print(f"missing: {error}", flush=True)
        code = 127
    else:
        assert process.stdout is not None
        for line in process.stdout:
            print(line, end="", flush=True)
        code = process.wait()
    duration = time.monotonic() - started
    print(f"exit={code} duration={duration:.1f}s", flush=True)
    return {"name": name, "command": command, "exit": code,
            "duration_s": round(duration, 1)}


def capture(command: list[str], *, cwd: Path | None = None) -> str:
    try:
        result = subprocess.run([str(part) for part in command],
                                cwd=str(cwd) if cwd else None,
                                capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired) as error:
        return f"missing: {error}"
    output = (result.stdout + result.stderr).strip().splitlines()
    return output[0] if output else "missing"


def root_prefix() -> list[str]:
    return [] if os.geteuid() == 0 else ["sudo"]


APT_UPDATED = False


def apt_update(prefix: list[str]) -> list[dict[str, object]]:
    global APT_UPDATED
    if APT_UPDATED:
        return []
    APT_UPDATED = True
    return [run("apt-update", [*prefix, "apt-get", "update"])]


def clone(repo_url: str, ref: str) -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    if REPO.exists():
        results.append(run("clean-repo", ["rm", "-rf", str(REPO)]))
    results.append(run("clone", ["git", "clone", "--depth", "1",
                                repo_url, str(REPO)]))
    if results[-1]["exit"] != 0:
        return results
    if ref and ref != "HEAD":
        fetched = run("fetch-ref", ["git", "fetch", "--depth", "1",
                                    "origin", ref], cwd=REPO)
        results.append(fetched)
        if fetched["exit"] != 0:
            print("ERROR: ref is not on origin; push the commit first or "
                  "pass a pushed --ref", flush=True)
            results.append({"name": "ref-mismatch", "command": [],
                            "exit": 1, "duration_s": 0})
            return results
        results.append(run("checkout", ["git", "checkout", "--detach",
                                        "FETCH_HEAD"], cwd=REPO))
        head = capture(["git", "rev-parse", "HEAD"], cwd=REPO)
        if len(ref) == 40 and head != ref:
            print(f"ERROR: checked out {head}, expected {ref}", flush=True)
            results.append({"name": "ref-mismatch", "command": [],
                            "exit": 1, "duration_s": 0})
            return results
    results.append(run("rev-parse", ["git", "rev-parse", "HEAD"], cwd=REPO))
    return results


def install_node() -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    node = shutil.which("node")
    major = 0
    if node:
        version = capture(["node", "--version"])
        try:
            major = int(version.lstrip("v").split(".")[0])
        except ValueError:
            major = 0
    if major >= 22:
        print(f"node already present: {version}", flush=True)
        return results
    prefix = root_prefix()
    results.extend(apt_update(prefix))
    results.append(run("node-source", ["bash", "-c",
        "curl -fsSL https://deb.nodesource.com/setup_22.x | bash -"]))
    results.append(run("apt-node", [*prefix, "apt-get", "install", "-y",
                                    "nodejs"]))
    return results


def install_python() -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    if shutil.which("uv") is None:
        results.append(run("install-uv", ["bash", "-c",
            "curl -LsSf https://astral.sh/uv/install.sh | sh"]))
        os.environ["PATH"] = (str(Path.home() / ".local" / "bin")
                             + os.pathsep + os.environ["PATH"])
    results.append(run("python-3.14", ["uv", "python", "install", "3.14"]))
    results.append(run("venv", ["uv", "venv", "--python", "3.14",
                               str(VENV)]))
    results.append(run("pip", ["uv", "pip", "install", "--python",
                              str(VENV_PY), "requests", "cryptography",
                              "ruff", "pyyaml"]))
    return results


def install_rust() -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    if shutil.which("cc") is None:
        prefix = root_prefix()
        results.extend(apt_update(prefix))
        results.append(run("apt-build-essential", [*prefix, "apt-get", "install",
                                                   "-y", "build-essential"]))
    if shutil.which("cargo") is None:
        results.append(run("install-rust", ["bash", "-c",
            "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs"
            " | sh -s -- -y --profile minimal --default-toolchain stable"]))
        os.environ["PATH"] = (str(Path.home() / ".cargo" / "bin")
                             + os.pathsep + os.environ["PATH"])
    results.append(run("cargo-version", ["cargo", "--version"]))
    return results


def install_chrome() -> list[dict[str, object]]:
    if Path("/opt/google/chrome/chrome").exists():
        print("google-chrome already present", flush=True)
        return []
    prefix = root_prefix()
    results = list(apt_update(prefix))
    results.append(run("download-chrome", ["bash", "-c",
        "wget -q https://dl.google.com/linux/direct/"
        "google-chrome-stable_current_amd64.deb -O /tmp/google-chrome.deb"]))
    results.append(run("apt-chrome", [*prefix, "apt-get", "install", "-y",
                                       "/tmp/google-chrome.deb"]))
    return results


def python_env() -> dict[str, str]:
    env = os.environ.copy()
    env["PATH"] = str(VENV / "bin") + os.pathsep + env["PATH"]
    # Explicit module names (unittest discover normally adds tests/ itself).
    env["PYTHONPATH"] = os.pathsep.join(
        [str(REPO / "tests"), str(REPO),
         env.get("PYTHONPATH", "")]).rstrip(os.pathsep)
    return env


def rust_env() -> dict[str, str]:
    env = os.environ.copy()
    env["PATH"] = (str(Path.home() / ".cargo" / "bin") + os.pathsep
                   + env["PATH"])
    env["CARGO_TARGET_DIR"] = str(CONTENT / "target")
    env["CARGO_INCREMENTAL"] = "0"
    env["RUST_BACKTRACE"] = "1"
    return env


def suite_modules() -> list[str]:
    modules = sorted(path.stem for path in (REPO / "tests").glob("test_*.py"))
    return [name for name in modules
            if name not in EXCLUDED_SUITE_MODULES]


def run_python_gates() -> list[dict[str, object]]:
    env = python_env()
    python = str(VENV_PY)
    results = [
        run("compileall", [python, "-m", "compileall", "-q", ".", "-x",
            r"(^|[/\\])(node_modules|web/node_modules|\.git|\.worktrees)([/\\]|$)"],
            cwd=REPO, env=env),
        run("ruff", [python, "-m", "ruff", "check", "."], cwd=REPO, env=env),
        run("check-share-names", [python, "scripts/check_share_names.py"],
            cwd=REPO, env=env),
        run("check-retired-features",
            [python, "scripts/check_retired_features.py"], cwd=REPO, env=env),
        run("check-line-endings", [python, "scripts/check_line_endings.py"],
            cwd=REPO, env=env),
        run("check-process-kills", [python, "scripts/check_process_kills.py"],
            cwd=REPO, env=env),
        run("check-desktop-ui", [python, "scripts/check_desktop_ui.py"],
            cwd=REPO, env=env),
        run("check-docs-references",
            [python, "scripts/check_docs_references.py"], cwd=REPO, env=env),
        run("check-generated", ["node",
            "web/scripts/backend-contract/check-generated.mjs"], cwd=REPO),
        run("python-suite", [python, "-m", "unittest", *suite_modules()],
            cwd=REPO, env=env),
    ]
    return results


def run_web_gates() -> list[dict[str, object]]:
    web = REPO / "web"
    results = [
        run("npm-ci", ["npm", "ci", "--no-audit", "--no-fund"], cwd=web),
        run("tsc", ["npx", "tsc", "--noEmit"], cwd=web),
        run("check-contracts", ["npm", "run", "check:contracts"], cwd=web),
        run("check-logs", ["npm", "run", "check:logs"], cwd=web),
        run("check-um", ["npm", "run", "check:um"], cwd=web),
        run("check-cloud-console", ["npm", "run", "check:cloud-console"],
            cwd=web),
    ]
    return results


def run_rust_gates() -> list[dict[str, object]]:
    return [run("rust-tests", ["cargo", "test", "--workspace", "--",
                               "--test-threads=1"],
                cwd=REPO / "rust", env=rust_env())]


def repeat(name: str, command: list[str], *, cwd: Path,
           env: dict[str, str], times: int) -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    for index in range(1, times + 1):
        results.append(run(f"{name}-{index}", command, cwd=cwd, env=env))
    return results


def environment() -> dict[str, object]:
    return {
        "platform": platform.platform(),
        "cpu_count": os.cpu_count(),
        "python": sys.version.split()[0],
        "node": capture(["node", "--version"]),
        "cargo": capture(["cargo", "--version"]),
        "git": capture(["git", "--version"]),
    }


def write_summary(job: str, ref: str, repo_url: str,
                  results: list[dict[str, object]],
                  started: str) -> None:
    EVIDENCE.mkdir(parents=True, exist_ok=True)
    head = (capture(["git", "rev-parse", "HEAD"], cwd=REPO)
            if REPO.exists() else "missing")
    summary = {
        "job": job,
        "ref": ref,
        "repo": repo_url,
        "repo_head": head,
        "started_at": started,
        "finished_at": datetime.now(timezone.utc).isoformat(),
        "environment": environment(),
        "excluded_suite_modules": sorted(EXCLUDED_SUITE_MODULES),
        "results": results,
        "failed": [item["name"] for item in results if item["exit"] != 0],
    }
    (EVIDENCE / "summary.json").write_text(
        json.dumps(summary, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8")
    with tarfile.open(TARBALL, "w:gz") as archive:
        archive.add(EVIDENCE, arcname="evidence")
    print(f"\nEVIDENCE_TARBALL={TARBALL}", flush=True)
    print(f"SUMMARY={EVIDENCE / 'summary.json'}", flush=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--job", required=True,
                        choices=["gates", "rust-repeat", "python-repeat"])
    parser.add_argument("--ref", default="HEAD")
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--repo", default=DEFAULT_REPO)
    args = parser.parse_args()

    started = datetime.now(timezone.utc).isoformat()
    EVIDENCE.mkdir(parents=True, exist_ok=True)
    results: list[dict[str, object]] = []

    results.extend(clone(args.repo, args.ref))
    if any(item["exit"] != 0 for item in results):
        write_summary(args.job, args.ref, args.repo, results, started)
        return 1
    if args.job in ("gates", "python-repeat"):
        results.extend(install_node())
        results.extend(install_python())
    if args.job in ("gates", "rust-repeat"):
        results.extend(install_rust())

    if args.job == "gates":
        results.extend(install_chrome())
        results.extend(run_python_gates())
        results.extend(run_web_gates())
        results.extend(run_rust_gates())
    elif args.job == "python-repeat":
        results.extend(repeat("python-suite",
            [str(VENV_PY), "-m", "unittest", *suite_modules()],
            cwd=REPO, env=python_env(), times=args.repeat))
    elif args.job == "rust-repeat":
        results.extend(repeat("rust-tests",
            ["cargo", "test", "--workspace", "--", "--test-threads=1"],
            cwd=REPO / "rust", env=rust_env(), times=args.repeat))

    write_summary(args.job, args.ref, args.repo, results, started)
    failed = [item for item in results if item["exit"] != 0]
    if failed:
        print(f"\nFAILED: {', '.join(str(item['name']) for item in failed)}",
              flush=True)
        return 1
    print("\nPASS", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
