#!/usr/bin/env python3
"""Run the supplementary Linux gates on a disposable Colab VM.

The local orchestrator uploads ``/content/source.zip`` and its sha256; this script
verifies the archive, extracts it to ``/content/repo`` and runs the gates. It never
clones from origin, so unpushed local commits are covered. The VM is disposable:
no credentials, no production data and no user state ever reach it.

Exit codes: 0 success, 1 gate failure, 3 infrastructure failure.
"""
from __future__ import annotations

import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import time
import zipfile
from datetime import datetime, timezone
from pathlib import Path

CONTENT = Path("/content")
REPO = CONTENT / "repo"
SOURCE_ARCHIVE = CONTENT / "source.zip"
VENV = CONTENT / "venv"
VENV_PY = VENV / "bin" / "python"
EVIDENCE = CONTENT / "evidence"
PINNED = {"python": "3.14.9", "node": "22.23.4", "rust": "1.100.0"}
EXIT_OK, EXIT_GATE, EXIT_INFRA = 0, 1, 3

# These freshness checks need machine-local state that a fresh archive never has:
# the committed fixtures were generated with the local share secret key, and the
# docs hash depends on the local generator run. They stay on the machine that
# owns that state; the rest of the suite runs here.
EXCLUDED_SUITE_MODULES = frozenset({
    "test_rust_contract_fixture",
    "test_rust_store_fixture",
})

# These gates compare the working tree with git history. The archive is a clean
# snapshot without .git, so there is nothing to compare; the machine that owns
# the repository runs them in scripts/check.sh.
EXCLUDED_GATES = frozenset({"check-line-endings"})


def run(name: str, command: list[str], *, cwd: Path | None = None,
        env: dict[str, str] | None = None) -> dict[str, object]:
    parts = [str(part) for part in command]
    print(f"\n== {name}", flush=True)
    print("$ " + " ".join(parts), flush=True)
    started = time.monotonic()
    code = 0
    try:
        process = subprocess.Popen(parts, cwd=str(cwd) if cwd else None,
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
    return {"name": name, "exit": code, "duration_s": round(duration, 1)}


def capture(command: list[str], *, cwd: Path | None = None) -> str:
    try:
        result = subprocess.run([str(part) for part in command],
                                cwd=str(cwd) if cwd else None,
                                capture_output=True, text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired) as error:
        return f"missing: {error}"
    lines = (result.stdout + result.stderr).strip().splitlines()
    return lines[0] if lines else "missing"


def root_prefix() -> list[str]:
    return [] if os.geteuid() == 0 else ["sudo"]


APT_UPDATED = False


def apt_update(prefix: list[str]) -> list[dict[str, object]]:
    global APT_UPDATED
    if APT_UPDATED:
        return []
    APT_UPDATED = True
    return [run("apt-update", [*prefix, "apt-get", "update"])]


def extract_source(archive: Path, expected: str) -> bool:
    if not archive.exists():
        print(f"missing source archive: {archive}", flush=True)
        return False
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != expected:
        print(f"source sha256 mismatch: {actual} != {expected}", flush=True)
        return False
    if REPO.exists():
        shutil.rmtree(REPO)
    REPO.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(REPO)
    print(f"source verified and extracted to {REPO}", flush=True)
    return True


def install_node() -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    node = shutil.which("node")
    if node:
        version = capture(["node", "--version"])
        if version == f"v{PINNED['node']}":
            print(f"node already present: {version}", flush=True)
            return results
    prefix = root_prefix()
    results.extend(apt_update(prefix))
    results.append(run("download-node", ["bash", "-c",
        "curl -fsSL https://nodejs.org/dist/v22.23.4/"
        "node-v22.23.4-linux-x64.tar.xz -o /tmp/node.tar.xz"]))
    results.append(run("extract-node", ["bash", "-c",
        "mkdir -p /opt/node-22.23.4 && tar -xJf /tmp/node.tar.xz "
        "-C /opt/node-22.23.4 --strip-components=1"]))
    os.environ["PATH"] = "/opt/node-22.23.4/bin:" + os.environ["PATH"]
    results.append(run("node-version", ["node", "--version"]))
    return results


def install_python() -> list[dict[str, object]]:
    results: list[dict[str, object]] = []
    if shutil.which("uv") is None:
        results.append(run("install-uv", ["bash", "-c",
            "curl -LsSf https://astral.sh/uv/install.sh | sh"]))
        os.environ["PATH"] = (str(Path.home() / ".local" / "bin")
                             + os.pathsep + os.environ["PATH"])
    results.append(run("python", ["uv", "python", "install",
                                  PINNED["python"]]))
    results.append(run("venv", ["uv", "venv", "--python", PINNED["python"],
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
    if shutil.which("rustup") is None:
        results.append(run("install-rustup", ["bash", "-c",
            "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs"
            " | sh -s -- -y --profile minimal --default-toolchain none"]))
        os.environ["PATH"] = (str(Path.home() / ".cargo" / "bin")
                             + os.pathsep + os.environ["PATH"])
    results.append(run("rust-toolchain", ["rustup", "toolchain", "install",
                                          PINNED["rust"], "--profile",
                                          "minimal"]))
    results.append(run("rust-default", ["rustup", "default", PINNED["rust"]]))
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
    return [name for name in modules if name not in EXCLUDED_SUITE_MODULES]


def run_python_gates() -> list[dict[str, object]]:
    env = python_env()
    python = str(VENV_PY)
    return [
        run("compileall", [python, "-m", "compileall", "-q", ".", "-x",
            r"(^|[/\\])(node_modules|web/node_modules|\.git|\.worktrees)([/\\]|$)"],
            cwd=REPO, env=env),
        run("ruff", [python, "-m", "ruff", "check", "."], cwd=REPO, env=env),
        run("check-share-names", [python, "scripts/check_share_names.py"],
            cwd=REPO, env=env),
        run("check-retired-features",
            [python, "scripts/check_retired_features.py"], cwd=REPO, env=env),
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


def run_web_gates() -> list[dict[str, object]]:
    web = REPO / "web"
    return [
        run("npm-ci", ["npm", "ci", "--no-audit", "--no-fund"], cwd=web),
        run("tsc", ["npx", "tsc", "--noEmit"], cwd=web),
        run("check-contracts", ["npm", "run", "check:contracts"], cwd=web),
        run("check-logs", ["npm", "run", "check:logs"], cwd=web),
        run("check-um", ["npm", "run", "check:um"], cwd=web),
        run("check-cloud-console", ["npm", "run", "check:cloud-console"],
            cwd=web),
    ]


def rust_smoke() -> list[dict[str, object]]:
    return [run("rust-smoke", ["cargo", "test", "--locked", "-p",
                                "um-console", "--test", "display_rfb"],
                cwd=REPO / "rust", env=rust_env())]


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
        "python": (capture([str(VENV_PY), "--version"])
                   if VENV_PY.exists() else capture(["python3", "--version"])),
        "node": capture(["node", "--version"]),
        "cargo": capture(["cargo", "--version"]),
        "rustc": capture(["rustc", "--version"]),
        "uv": capture(["uv", "--version"]),
        "git": capture(["git", "--version"]),
    }


def write_receipt(job: str, ref: str, source_sha256: str,
                  results: list[dict[str, object]], failure_kind: str | None,
                  exit_code: int) -> int:
    EVIDENCE.mkdir(parents=True, exist_ok=True)
    receipt = {
        "authority_tier": "supplemental",
        "job": job,
        "ref": ref,
        "source_sha256": source_sha256,
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "toolchain": environment(),
        "excluded_suite_modules": sorted(EXCLUDED_SUITE_MODULES),
        "excluded_gates": sorted(EXCLUDED_GATES),
        "results": results,
        "failed": [item["name"] for item in results if item["exit"] != 0],
        "failure_kind": failure_kind,
        "exit_code": exit_code,
        "session_stopped": False,
    }
    path = EVIDENCE / "receipt.json"
    path.write_text(json.dumps(receipt, indent=2, ensure_ascii=False) + "\n",
                     encoding="utf-8")
    print(f"\nRECEIPT={path}", flush=True)
    return exit_code


def main() -> int:
    job = os.environ.get("UM_COLAB_JOB", "")
    ref = os.environ.get("UM_COLAB_REF", "HEAD")
    source_sha256 = os.environ.get("UM_COLAB_SOURCE_SHA256", "")
    repeat = int(os.environ.get("UM_COLAB_REPEAT", "3"))
    if job not in ("gates", "rust-repeat", "python-repeat"):
        print("unknown job", file=sys.stderr)
        return EXIT_INFRA
    if not source_sha256:
        print("missing source sha256", file=sys.stderr)
        return EXIT_INFRA

    results: list[dict[str, object]] = []
    if not extract_source(SOURCE_ARCHIVE, source_sha256):
        results.append({"name": "extract-source", "exit": EXIT_INFRA,
                        "duration_s": 0})
        return write_receipt(job, ref, source_sha256, results, "infra",
                             EXIT_INFRA)

    toolchain: list[dict[str, object]] = []
    if job in ("gates", "python-repeat"):
        toolchain.extend(install_node())
        toolchain.extend(install_python())
    if job in ("gates", "rust-repeat"):
        toolchain.extend(install_rust())
    if job == "gates":
        toolchain.extend(install_chrome())
    results.extend(toolchain)
    if any(item["exit"] != 0 for item in toolchain):
        return write_receipt(job, ref, source_sha256, results, "infra",
                             EXIT_INFRA)

    gate_results: list[dict[str, object]] = []
    if job == "gates":
        gate_results.extend(run_python_gates())
        gate_results.extend(run_web_gates())
        gate_results.extend(rust_smoke())
        gate_results.extend(run_rust_gates())
    elif job == "python-repeat":
        gate_results.extend(repeat("python-suite",
            [str(VENV_PY), "-m", "unittest", *suite_modules()],
            cwd=REPO, env=python_env(), times=repeat))
    elif job == "rust-repeat":
        gate_results.extend(repeat("rust-tests",
            ["cargo", "test", "--workspace", "--", "--test-threads=1"],
            cwd=REPO / "rust", env=rust_env(), times=repeat))
    results.extend(gate_results)
    if any(item["exit"] != 0 for item in gate_results):
        return write_receipt(job, ref, source_sha256, results, "gate",
                             EXIT_GATE)
    return write_receipt(job, ref, source_sha256, results, None, EXIT_OK)


if __name__ == "__main__":
    sys.exit(main())
