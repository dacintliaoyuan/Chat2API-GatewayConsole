"""交互式 Windows 实机验收。只连接本轮在 7998 启动的网关和随机回环上游。"""

import argparse
from contextlib import ExitStack, contextmanager
from datetime import datetime, timezone
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
PROBE = ROOT / "scripts/desktop_tray_probe.ps1"
HOST = "127.0.0.1"
PORT = 7998


def verify_port_free(port):
    """端口可能只有出站连接或绑定，没有监听。使用与桌面验收相同的独占条件。"""
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        if os.name == "nt":
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        listener.bind((HOST, port))
        listener.listen(1)


def verify_lifecycle(before, current):
    for snapshot in (before, current):
        activity = snapshot["activity"]
        if activity.keys() != snapshot["tasks"].keys() or any(
                not {"last", "next", "result", "state"} <= item.keys() for item in activity.values()):
            raise RuntimeError("计划任务运行证据不完整")
    for key, label in (("tasks", "计划任务"), ("startup", "登录启动项")):
        if before[key] != current[key]:
            raise RuntimeError(f"本轮未更改启动偏好，但{label}定义发生变化，请核对现场")


def prepare(run, parent_env, *, portable=False):
    local = run / "Local"
    roaming = run / "Roaming"
    app = run / "data" if portable else local / "UM2API"
    local.mkdir()
    (app / "instance").mkdir(parents=True)
    roaming.mkdir()
    config = {"version": 2, "model_api_port": PORT, "intro_dismissed": True,
              "auto_refresh": 0, "notifications": {"enabled": False}}
    (app / "desktop.json").write_text(json.dumps(config), encoding="utf-8")
    (app / "updates.json").write_text(json.dumps({
        "version": 1, "channel": "preview", "auto_check": False,
    }), encoding="utf-8")
    env = {k: v for k, v in parent_env.items() if not k.upper().startswith(("UM_", "CHAT2API_"))}
    # 已由脚本启动本轮网关。若其退出，显式的不存在路径阻止查找任何其他网关。
    env.update(LOCALAPPDATA=str(local), APPDATA=str(roaming),
               CHAT2API_UPSTREAM_FAULT_LOG=str(app / "instance" / "upstream-faults.json"),
               UM_DESKTOP_GATEWAY_BIN=str(run / "no-fallback.exe"), CHAT2API_NO_BROWSER="1")
    return env


def gateway_args(run, port, *, portable=False):
    root = run / ("data/instance" if portable else "Local/UM2API/instance")
    backend = f"http://{HOST}:{port}"
    (root / "admin-control-token").write_text(secrets.token_hex(32), encoding="ascii")
    (root / "token.json").write_text(json.dumps({
        "url": backend, "token": secrets.token_hex(32),
        "saved_at": datetime.now(timezone.utc).isoformat(),
    }), encoding="utf-8")
    args = ["--mode", "production", "--desktop-instance", "--role", "local", "--port", str(PORT),
            "--upstream-base-url", backend, "--no-browser"]
    files = {"usage-log": "usage.jsonl", "service-log": "gateway.log", "profile-dir": "profile",
             "token-file": "token.json", "auth-state-file": "auth-state.json",
             "control-token-file": "admin-control-token", "capture-dir": "capture"}
    for option, name in files.items():
        args.extend([f"--{option}", str(root / name)])
    return args


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        if self.path == "/api/config":
            self.wfile.write(b'{"name":"local-test","status":true}')
        else:
            self.wfile.write(b'{"object":"list","data":[{"id":"fixture","name":"fixture"}]}')

    def do_POST(self):
        body = self.rfile.read(min(int(self.headers.get("Content-Length", "0")), 65536))
        if not body or not json.loads(body).get("stream"):
            self.send_error(400)
            return
        first = b'data: {"choices":[{"index":0,"delta":{"content":"first-token"}}]}\n\n'
        last = (b'data: {"choices":[{"index":0,"delta":{"content":"last-token"},'
                b'"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(first + last)))
        self.end_headers()
        self.wfile.write(first)
        self.wfile.flush()
        # 由托盘检查显式放行最后一段，避免只验证到一个已经结束的请求。
        if self.server.release.wait(60):
            self.wfile.write(last)


def probe(action, run, app=None, gateway=None, fault_copy=False, *, packaged=False):
    command = ["pwsh", "-NoProfile", "-NonInteractive", "-File", str(PROBE),
               "-Action", action, "-Run", str(run)]
    if gateway is not None:
        command += ["-GatewayId", str(gateway.pid)]
    if app is not None:
        command += ["-AppId", str(app.pid)]
    if packaged:
        command.append("-Packaged")
    if fault_copy:
        command.append("-FaultCopy")
    result = subprocess.run(command, capture_output=True, encoding="utf-8", errors="replace",
                            timeout=115 if action == "AfterWatch" else 45, creationflags=subprocess.CREATE_NO_WINDOW)
    if result.returncode:
        raise RuntimeError(f"{action} 失败，退出码 {result.returncode}\n{result.stderr}{result.stdout}")


@contextmanager
def child(exe, args, env, run):
    # 保留 CreateProcess 返回的原始句柄。异常清理也不会重新按名字或 PID 查找进程。
    with (run / f"{exe.stem}.log").open("xb") as log:
        proc = subprocess.Popen([str(exe), *args], cwd=run, env=env, stdin=subprocess.DEVNULL,
                                stdout=log, stderr=log, creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=10)


def check_stream(server, exercise):
    conn = http.client.HTTPConnection(HOST, PORT, timeout=65)
    try:
        payload = {"stream": True, "model": "fixture",
                   "messages": [{"role": "user", "content": "native smoke fixture"}]}
        conn.request("POST", "/v1/chat/completions", json.dumps(payload),
                     {"Content-Type": "application/json"})
        response = conn.getresponse()
        if response.status != 200:
            raise RuntimeError(f"合成流返回 HTTP {response.status}")
        while True:
            line = response.readline()
            if not line or b"[DONE]" in line:
                raise RuntimeError("合成流提前结束")
            if b"first-token" in line:
                break
        exercise()
        server.release.set()
        body = response.read()
        if b"last-token" not in body or b"[DONE]" not in body:
            raise RuntimeError("收起和恢复后未收到完整的流式结尾")
    finally:
        server.release.set()
        conn.close()


def check(app_path, gateway_path, run, fault_copy, watch_cycle=False, *, package=False, prepared=None):
    probe("Preflight", run)
    verify_port_free(PORT)
    portable = package and (run / "portable.flag").is_file()
    env = prepared if prepared is not None else prepare(run, os.environ, portable=portable)
    kind = ("portable" if portable else "installed") if package else ("fault-copy" if fault_copy else "ordinary")
    metadata = {"started": datetime.now(timezone.utc).isoformat(), "kind": kind}
    app_name, gateway_name = (("UM2API.exe", "um-gateway.exe") if package else
                              ("um-desktop.exe", "um-gateway-candidate.exe"))
    for src, name in [(app_path, app_name), (gateway_path, gateway_name)]:
        exe = run / name
        if package:
            if src != exe or exe.resolve(strict=True) != exe or not exe.is_file() or fault_copy:
                raise ValueError("成品必须来自本轮隔离目录")
        else:
            shutil.copyfile(src, exe)
        with exe.open("rb") as reader:
            metadata[name] = hashlib.file_digest(reader, "sha256").hexdigest()
    report = run / "evidence.json"
    report.write_text(json.dumps(metadata, indent=2), encoding="utf-8")
    with ExitStack() as stack:
        server = stack.enter_context(ThreadingHTTPServer((HOST, 0), Upstream))
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.shutdown)
        args = gateway_args(run, server.server_port, portable=portable)
        gateway = stack.enter_context(child(run / gateway_name, args, env, run))
        probe("Ready", run, gateway=gateway, packaged=package)
        app = stack.enter_context(child(run / app_name, [], env, run))
        check_stream(server, lambda: probe("Exercise", run, app, gateway, fault_copy, packaged=package))
        quit_started = time.monotonic()
        probe("Quit", run, app, gateway, fault_copy, packaged=package)
        for proc in (app, gateway):
            if proc.wait(timeout=15) != 0:
                raise RuntimeError("实机验收进程异常退出")
        metadata.update(app=app.pid, gateway=gateway.pid, stream="first-token → last-token → [DONE]",
                        quit_ms=round(1000 * (time.monotonic() - quit_started)))
        verify_port_free(PORT)
    before = json.loads((run / "Preflight.json").read_text(encoding="utf-8"))
    stages = ["Running", "Tray", "Finished"]
    if watch_cycle:
        stages.append("AfterWatch")
    for stage in stages:
        if stage in ("Finished", "AfterWatch"):
            probe(stage, run)
            verify_port_free(PORT)
        verify_lifecycle(before, json.loads((run / f"{stage}.json").read_text(encoding="utf-8")))
    metadata.update(rebound_port=PORT, tasks=len(before["tasks"]), startup=len(before["startup"]),
                    watch_cycle=watch_cycle)
    metadata.update(finished=datetime.now(timezone.utc).isoformat(), passed=True)
    report.write_text(json.dumps(metadata, indent=2, ensure_ascii=False), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--gateway", type=Path, required=True)
    parser.add_argument("--fault-copy", action="store_true", help="仅限带有测试标志文件支持的隔离副本")
    parser.add_argument("--watch-cycle", action="store_true", help="仅用于已配置本机每分钟守护任务的环境，退出后再观察一轮")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("需要交互式 Windows 桌面")
    parent = ROOT / "tmp/desktop-native"
    parent.mkdir(exist_ok=True, parents=True)
    run = Path(tempfile.mkdtemp(prefix="run-", dir=parent))
    print(f"本轮隔离目录 {run}", flush=True)
    check(args.app.resolve(strict=True), args.gateway.resolve(strict=True), run, args.fault_copy, args.watch_cycle)
    print("通过，测试窗口与网关都已退出。")


if __name__ == "__main__":
    main()
