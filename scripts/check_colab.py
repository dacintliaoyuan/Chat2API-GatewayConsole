#!/usr/bin/env python3
"""Local orchestrator for the supplementary Colab verification.

The Colab VM is a disposable Linux machine. This script builds a local
``git archive`` of the current commit (unpushed commits included), audits it,
uploads it, and runs the gates remotely. A green run is supplementary evidence,
not a replacement for GitHub Actions or the local Windows gate.

Exit codes: 0 success, 1 gate failure, 2 local refusal, 3 infrastructure
failure.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PINNED = {"python": "3.14.9", "node": "22.23.4", "rust": "1.100.0"}
COLAB_VERSION = "0.8.0"
SENSITIVE_PREFIXES = ("data/", "profile/")
SENSITIVE_NAMES = {
    "chat2api/token.json",
    "credentials.json",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
}
SENSITIVE_SUFFIXES = (".key", ".pem", ".pfx", ".p12")
EXIT_OK, EXIT_GATE, EXIT_REFUSED, EXIT_INFRA = 0, 1, 2, 3
REDACTIONS = (
    (re.compile(r"(?i)(Bearer\s+)[A-Za-z0-9._~+/=-]+"), r"\1<redacted>"),
    (re.compile(r"(?i)((?:key|token|password|secret)=)[^\s&]+"), r"\1<redacted>"),
)

LOG_HANDLE = None


class InfraError(RuntimeError):
    """A local or remote infrastructure step failed."""


def redact(text: str) -> str:
    for pattern, replacement in REDACTIONS:
        text = pattern.sub(replacement, text)
    return text


def emit(text: str) -> None:
    line = redact(text)
    print(line, flush=True)
    if LOG_HANDLE is not None:
        LOG_HANDLE.write(line + "\n")
        LOG_HANDLE.flush()


def run(name: str, command: list[str], *, cwd: Path | None = None,
        env: dict[str, str] | None = None, stream: bool = True) -> dict[str, object]:
    parts = [str(part) for part in command]
    emit(f"\n== {name}")
    emit("$ " + " ".join(parts))
    started = time.monotonic()
    code = 0
    try:
        process = subprocess.Popen(parts, cwd=str(cwd) if cwd else None,
                                    env=env, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True,
                                    bufsize=1)
    except FileNotFoundError as error:
        emit(f"missing: {error}")
        code = 127
    else:
        assert process.stdout is not None
        if stream:
            for line in process.stdout:
                emit(line.rstrip("\n"))
        else:
            process.stdout.read()
        code = process.wait()
    duration = time.monotonic() - started
    emit(f"exit={code} duration={duration:.1f}s")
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


def colab_command() -> list[str]:
    colab = shutil.which("colab")
    if colab:
        version = capture([colab, "version"])
        if COLAB_VERSION in version:
            return [colab]
    uvx = shutil.which("uvx")
    if uvx:
        return [uvx, "--from", f"google-colab-cli=={COLAB_VERSION}", "colab"]
    raise InfraError(f"colab {COLAB_VERSION} or uvx is required")


def tracked_paths() -> list[str]:
    result = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT,
                            capture_output=True, text=True, timeout=60)
    return [path for path in result.stdout.split("\0") if path]


def audit_sensitive() -> list[str]:
    problems: list[str] = []
    for path in tracked_paths():
        normalized = path.replace("\\", "/")
        name = normalized.rsplit("/", 1)[-1]
        if normalized.startswith(SENSITIVE_PREFIXES):
            problems.append(path)
        elif normalized in SENSITIVE_NAMES or name in SENSITIVE_NAMES:
            problems.append(path)
        elif name == ".env" or name.startswith(".env."):
            problems.append(path)
        elif normalized.endswith(SENSITIVE_SUFFIXES):
            problems.append(path)
    return problems


def dirty_tracked() -> list[str]:
    result = subprocess.run(["git", "status", "--porcelain",
                             "--untracked-files=no"],
                            cwd=ROOT, capture_output=True, text=True,
                            timeout=60)
    return [line for line in result.stdout.splitlines() if line.strip()]


def resolve_ref(ref: str) -> str:
    result = subprocess.run(["git", "rev-parse", ref], cwd=ROOT,
                            capture_output=True, text=True, timeout=60)
    resolved = result.stdout.strip()
    return resolved or ref


def evidence_dir(ref: str) -> Path:
    override = os.environ.get("COLAB_EVIDENCE_ROOT")
    base = Path(override) if override else ROOT / "output" / "colab"
    short = ref[:7] if len(ref) >= 7 else ref
    run_id = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S")
    return base / f"{short}-{run_id}"


def prepare_archive(ref: str, directory: Path) -> tuple[Path, str]:
    archive = directory / "source.zip"
    result = run("archive", ["git", "archive", "--format=zip", "-o",
                              str(archive), ref], cwd=ROOT, stream=False)
    if result["exit"] != 0 or not archive.exists():
        raise InfraError("git archive failed")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    emit(f"SOURCE_SHA256={digest}")
    return archive, digest


def compute_balance(command: list[str]) -> None:
    result = subprocess.run([*command, "usage"], capture_output=True,
                            text=True, timeout=60)
    output = result.stdout + result.stderr
    match = re.search(r"Current balance:\s*([0-9.]+)", output)
    if not match:
        emit("WARNING: colab usage did not report a balance")
        return
    value = float(match.group(1))
    emit(f"COMPUTE_BALANCE={value:.2f}")
    if value < 30.0:
        emit("WARNING: compute balance below 30.0 CU")


def write_receipt(path: Path, payload: dict[str, object]) -> None:
    path.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n",
                     encoding="utf-8")


def update_session_stopped(path: Path, stopped: bool) -> None:
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return
    payload["session_stopped"] = stopped
    write_receipt(path, payload)


def run_env(command: list[str], out: Path) -> int:
    session = f"um-colab-env-{os.getpid()}"
    result = run("env", [*command, "run", "--timeout", "0", "-s",
                          session,
                          str(ROOT / "scripts" / "colab" / "env_probe.py")])
    return EXIT_OK if result["exit"] == 0 else EXIT_INFRA


def run_gates(command: list[str], args: argparse.Namespace, out: Path,
              archive: Path, digest: str) -> int:
    session = args.session or f"um-colab-{args.job}-{os.getpid()}"
    receipt = out / "receipt.json"
    code = EXIT_INFRA
    stopped = False
    try:
        created = run("new", [*command, "new", "-s", session])
        if created["exit"] != 0:
            return EXIT_INFRA
        uploaded = run("upload-source", [*command, "upload", "-s", session,
                                          str(archive), "/content/source.zip"])
        if uploaded["exit"] != 0:
            return EXIT_INFRA
        executed = run("gates", [
            *command, "exec", "-s", session, "--timeout", "0",
            "--env", f"UM_COLAB_JOB={args.job}",
            "--env", f"UM_COLAB_REF={args.ref}",
            "--env", f"UM_COLAB_SOURCE_SHA256={digest}",
            "--env", f"UM_COLAB_REPEAT={args.repeat}",
            "-f", str(ROOT / "scripts" / "colab" / "run_gates.py"),
        ])
        code = executed["exit"]
        downloaded = run("download-receipt", [
            *command, "download", "-s", session,
            "/content/evidence/receipt.json", str(receipt)])
        if downloaded["exit"] != 0:
            code = EXIT_INFRA
    finally:
        if args.keep:
            emit(f"keeping session {session}; stop it with: colab stop -s {session}")
        else:
            stopped = run("stop", [*command, "stop", "-s", session])["exit"] == 0
    if not receipt.exists():
        emit("receipt.json was not downloaded")
        return EXIT_INFRA
    update_session_stopped(receipt, stopped)
    payload = json.loads(receipt.read_text(encoding="utf-8"))
    failure_kind = payload.get("failure_kind")
    if payload.get("exit_code") not in (None, 0):
        return EXIT_GATE if failure_kind == "gate" else EXIT_INFRA
    return code


def run_probe(command: list[str], args: argparse.Namespace, out: Path) -> int:
    key = os.environ.get("UM_COLAB_PROBE_KEY", "")
    if not args.public_8003:
        emit("--public-8003 is required for probe")
        return EXIT_REFUSED
    if not key:
        emit("UM_COLAB_PROBE_KEY is required (a dedicated test Key)")
        return EXIT_REFUSED
    session = args.session or f"um-colab-probe-{os.getpid()}"
    key_file = out / ".probe_key"
    key_file.write_text(key, encoding="utf-8")
    try:
        os.chmod(key_file, 0o600)
    except OSError:
        pass
    try:
        try:
            key = key_file.read_text(encoding="utf-8").strip()
        except OSError as error:
            emit(f"cannot read probe Key file: {error}")
            return EXIT_REFUSED
        if not key:
            emit("probe Key file is empty")
            return EXIT_REFUSED
        created = run("new", [*command, "new", "-s", session])
        if created["exit"] != 0:
            return EXIT_INFRA
        uploaded = run("upload-key", [*command, "upload", "-s", session,
                                       str(key_file), "/content/.probe_key"])
        if uploaded["exit"] != 0:
            return EXIT_INFRA
        env_args = ["--env", f"UM_COLAB_PUBLIC_8003={args.public_8003}"]
        if args.cloud_8002:
            env_args += ["--env", f"UM_COLAB_CLOUD_8002={args.cloud_8002}"]
        if args.upstream:
            env_args += ["--env", f"UM_COLAB_UPSTREAM={args.upstream}"]
        executed = run("probe", [
            *command, "exec", "-s", session, "--timeout", "0",
            "--env", "UM_COLAB_PROBE_KEY_FILE=/content/.probe_key",
            *env_args,
            "-f", str(ROOT / "scripts" / "colab" / "network_probe.py"),
        ])
        code = executed["exit"]
        downloaded = run("download-probe", [
            *command, "download", "-s", session,
            "/content/evidence/probe.json", str(out / "probe.json")])
        if downloaded["exit"] != 0:
            code = EXIT_INFRA
        return code
    finally:
        key_file.unlink(missing_ok=True)
        if args.keep:
            emit(f"keeping session {session}; stop it with: colab stop -s {session}")
        else:
            run("stop", [*command, "stop", "-s", session])


def main() -> int:
    global LOG_HANDLE
    parser = argparse.ArgumentParser()
    parser.add_argument("--job", required=True,
                         choices=["env", "gates", "rust-repeat",
                                  "python-repeat", "probe"])
    parser.add_argument("--prepare-only", action="store_true")
    parser.add_argument("--allow-dirty", action="store_true")
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--ref", default="HEAD")
    parser.add_argument("--session")
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--public-8003")
    parser.add_argument("--cloud-8002")
    parser.add_argument("--upstream")
    args = parser.parse_args()
    args.ref = resolve_ref(args.ref)

    out = evidence_dir(args.ref)
    out.mkdir(parents=True, exist_ok=True)
    LOG_HANDLE = (out / "run.log").open("w", encoding="utf-8")
    try:
        emit(f"JOB={args.job} REF={args.ref}")
        emit(f"EVIDENCE={out}")

        try:
            command = colab_command()
        except InfraError as error:
            emit(str(error))
            return EXIT_INFRA

        dirty = dirty_tracked()
        if dirty and not args.allow_dirty:
            emit(f"working tree has {len(dirty)} tracked change(s); "
                 "commit them or pass --allow-dirty")
            return EXIT_REFUSED
        if dirty:
            emit(f"WARNING: {len(dirty)} tracked change(s) are excluded "
                 "from the archive (--allow-dirty)")

        sensitive = audit_sensitive()
        if sensitive:
            emit("refusing to upload sensitive tracked paths:")
            for path in sensitive:
                emit(f"  {path}")
            return EXIT_REFUSED

        try:
            archive, digest = prepare_archive(args.ref, out)
        except InfraError as error:
            emit(str(error))
            return EXIT_INFRA
        compute_balance(command)
        if args.prepare_only:
            emit(f"PREPARED={archive}")
            return EXIT_OK
        if args.job == "env":
            return run_env(command, out)
        if args.job in ("gates", "rust-repeat", "python-repeat"):
            return run_gates(command, args, out, archive, digest)
        if args.job == "probe":
            return run_probe(command, args, out)
        return EXIT_REFUSED
    finally:
        if LOG_HANDLE is not None:
            LOG_HANDLE.close()
            LOG_HANDLE = None


if __name__ == "__main__":
    sys.exit(main())
