"""在 Windows 上用同一回环上游对照直连与 Chat 网关，结果仅保存到本轮临时目录。"""

import argparse
from contextlib import ExitStack, closing
from dataclasses import dataclass, field
import hashlib
from http.client import HTTPConnection
from http.server import ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import threading
import time

if __package__:
    from . import check_desktop_native as native
else:
    import check_desktop_native as native

BODY = {"messages": [{"content": "fixture", "role": "user"}],
        "stream": True, "stream_options": {"include_usage": True}}


def sse(payload):
    return b"data: " + json.dumps(payload, separators=(",", ":")).encode() + b"\n\n"


def event(delta, reason=None):
    return sse({"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]})


META = event({"role": "assistant"})
CONTENT = [event({"content": str(k)}) for k in range(4)]
FINISH = event({}, "stop")
USAGE = sse({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}})
DONE = b"data: [DONE]\n\n"
OUTPUT = [META, *CONTENT, FINISH, USAGE, DONE]


def now():
    return time.perf_counter_ns() / 1_000_000


def percentiles(values):
    values = sorted(values)
    return {f"p{p}": round(values[math.ceil(p * len(values) / 100) - 1], 3) for p in (50, 95, 99)}


def run_context(binary, rounds):
    """只保留仓库相对路径，仓库外的构建按结果中的程序摘要核对。"""
    root, cwd = native.ROOT, Path.cwd()
    source = binary.relative_to(root).as_posix() if binary.is_relative_to(root) else "<外部网关>"
    return {
        "cwd": cwd.relative_to(root).as_posix() if cwd.is_relative_to(root) else "<仓库外>",
        "replay_from_root": ["python", "-X", "utf8", "scripts/measure_chat_stream.py",
                             "--gateway", source, "--rounds", str(rounds)],
        "python": platform.python_version(),
        "platform": [platform.system(), platform.version(), platform.machine()],
        "script_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "native_sha256": hashlib.sha256(Path(native.__file__).read_bytes()).hexdigest(),
        "scope": "仅测回环 Chat 合成短流，不含真实上游、并发、长稳和其他协议",
    }


def instance_root(flags, run):
    indexes = [index for index, flag in enumerate(flags) if flag == "--usage-log"]
    if len(indexes) != 1 or indexes[0] + 1 >= len(flags):
        raise ValueError("网关参数必须包含唯一的 --usage-log 路径")
    value = flags[indexes[0] + 1]
    if not value or value.startswith("--"):
        raise ValueError("网关参数缺少有效的 --usage-log 路径")
    path = Path(value)
    if not path.is_absolute():
        path = run / path
    root = path.resolve().parent
    if not root.is_relative_to(run.resolve()):
        raise ValueError("网关 --usage-log 路径越出本轮隔离目录")
    return root


@dataclass
class Exchange:
    case: str
    request_id: str | None = None
    arrivals: list = field(default_factory=list)
    sent: list = field(default_factory=list)
    seen: list = field(default_factory=list)
    chunks: list = field(default_factory=list)
    cancellable: threading.Event = field(default_factory=threading.Event)
    disconnected: threading.Event = field(default_factory=threading.Event)
    closed: threading.Event = field(default_factory=threading.Event)
    wake_sent: bool = False
    close_at: float | None = None
    cancel_at: float | None = None
    response_start: float | None = None
    done: float | None = None

    @property
    def attempts(self):
        return len(self.arrivals)

    def receive(self, chunk, at):
        self.chunks.append(chunk)
        if chunk in CONTENT:
            self.seen.append(at)
        elif chunk == DONE:
            self.done = at

    def metrics(self, start, headers, end):
        if self.chunks != OUTPUT or len(self.sent) != len(CONTENT):
            raise ValueError("收到的 SSE 事件与约定不符，不能计入样本")
        return {"arrival_ms": self.arrivals[0] - start, "headers_ms": headers - start,
                "source_headers_ms": self.response_start - start,
                "source_wait_ms": self.sent[0] - self.arrivals[-1],
                "first_ms": self.seen[0] - start,
                "source_ms": self.sent[0] - start, "forward_ms": self.seen[0] - self.sent[0],
                "gaps_ms": [b - a for a, b in zip(self.seen, self.seen[1:])],
                "done_ms": self.done - start, "end_ms": end - start, "tail_ms": end - self.done}


def check_record(sample, row):
    """上游收到几次、客户端读到什么、账本写了什么，三者独立对照。"""
    case = sample.case
    status, pieces, attempts = {
        "ok": ("ok", 4, (1,)),
        "retry": ("ok", 4, (2,)),
        "truncate": ("upstream_eof_without_done", 1, (1,)),
        "cancel_before": ("client_disconnected", 0, (1,)),
        "cancel_after": ("client_disconnected", 1, (1,)),
        # 取消与退避可能竞速。记录迟到的尝试，但不把它写成必需行为。
        "cancel_retry": ("client_disconnected", 0, (1, 2)),
    }[case]
    complete = status == "ok"
    if sample.attempts not in attempts or len(sample.seen) != pieces or (sample.done is not None) != complete:
        raise ValueError(f"{case} 上游尝试次数或客户端内容不符")
    if case == "cancel_after" and sample.chunks != [META, CONTENT[0]]:
        raise ValueError("取消前未收到约定的首段内容")
    if pieces and (not sample.request_id or row["request_id"] != sample.request_id):
        raise ValueError(f"{case} 响应与账本请求 ID 不同")
    usage = (row["input_tokens"], row["output_tokens"], row["total_tokens"], row["usage_source"])
    expected = (10, 4, 14, "upstream") if complete else (5, 0, 5, "estimated")
    estimated = not complete
    if row["status"] != status or row["estimated"] is not estimated or usage != expected:
        raise ValueError(f"{case} 结束状态或用量偏离夹具预期，实际为 {row['status']} {usage}")
    events = ["received", "sent"] + ["retry", "sent"] * (sample.attempts - 1)
    events += ["first_token", "finished"] if pieces else ["finished"]
    if [item["event"] for item in row["desktop_trace"]] != events:
        raise ValueError(f"{case} 计量时间线与实际流转不符")


def check_ledger(expected, rows):
    by_model = {row["model"]: row for row in rows}
    ids = {row["request_id"] for row in rows}
    if (len(rows) != len(expected) or by_model.keys() != expected.keys()
            or len(ids) != len(rows) or not all(ids)):
        raise ValueError("夹具请求、账本行与请求 ID 未能一一对应")
    for model, sample in expected.items():
        check_record(sample, by_model[model])
    return by_model


class FixtureServer(ThreadingHTTPServer):
    # server_close 等全部请求处理线程结束后才核对最终尝试数，防止漏计迟到请求。
    daemon_threads = False

    def __init__(self):
        super().__init__((native.HOST, 0), Source)
        self.samples = {}
        self.expected = {}


class Source(native.Upstream):
    # 避免把回环小包的 Nagle 等待误归为网关延迟。以 SSE 事件边界计时。
    disable_nagle_algorithm = True

    def do_POST(self):
        self.connection.settimeout(6)
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        sample = self.server.samples.get(body.pop("model", None))
        if self.path != "/api/chat/completions" or body != BODY or sample is None:
            self.send_error(400)
            return
        sample.arrivals.append(now())
        if sample.case in ("retry", "cancel_retry") and sample.attempts == 1:
            self.send_response(502)
            self.send_header("Content-Length", "0")
            self.end_headers()
            sample.cancellable.set()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(sum(map(len, OUTPUT))))
        sample.response_start = now()
        self.end_headers()
        try:
            self.wfile.write(META)
            if sample.case in ("cancel_before", "cancel_retry"):
                sample.cancellable.set()
                self.observe_close(sample)
                return
            for chunk in CONTENT:
                # 人为分隔四个内容事件，使客户端可以观测转发间隔。
                time.sleep(0.004)
                sample.sent.append(now())
                self.wfile.write(chunk)
                if sample.case == "cancel_after":
                    self.observe_close(sample)
                    return
                if sample.case == "truncate":
                    return
            self.wfile.write(FINISH + USAGE + DONE)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            sample.close_at = now()
            sample.closed.set()

    def observe_close(self, sample):
        # 静默流可能已结算但仍阻塞在上游读取。先等 1 秒观察自然关闭，再用一条
        # SSE 注释区分「再有数据就能释放」和「有数据也无法释放」，分别记录。
        if not sample.disconnected.wait(6):
            raise TimeoutError("未收到夹具客户端关闭通知")
        self.connection.settimeout(1)
        try:
            peer = self.connection.recv(1)
        except TimeoutError:
            self.wfile.write(b": wake\n\n")
            sample.wake_sent = True
            self.connection.settimeout(2)
            peer = self.connection.recv(1)
        if not peer:
            sample.close_at = now()
            sample.closed.set()


def exchange(server, arm, case):
    # 模型名仅作等长的夹具编号。首段前取消时，客户端收不到请求 ID。
    model = f"fx{len(server.samples):05}"
    sample = server.samples[model] = Exchange(case)
    direct = arm == "direct"
    if not direct:
        server.expected[model] = sample
    path = "/api/chat/completions" if direct else "/v1/chat/completions"
    port = server.server_port if direct else native.PORT
    body = json.dumps(dict(BODY, model=model), separators=(",", ":"), sort_keys=True)
    with closing(HTTPConnection(native.HOST, port, timeout=6)) as client:
        start = now()
        client.request("POST", path, body, {"Content-Type": "application/json"})
        if case in ("cancel_before", "cancel_retry"):
            if not sample.cancellable.wait(3):
                raise TimeoutError("未观测到预定的取消位置")
            sample.cancel_at = now()
        else:
            with client.getresponse() as response:
                headers = now()
                if response.status != 200:
                    raise ValueError(f"{arm} {case} 返回 HTTP {response.status}")
                sample.request_id = response.getheader("X-Request-Id")
                while line := response.readline():
                    if response.readline() != b"\n":
                        raise ValueError("夹具预期每个事件只有一行数据和一个空行")
                    sample.receive(line + b"\n", now())
                    if case == "cancel_after" and sample.seen:
                        sample.cancel_at = now()
                        break
                end = now()
    if sample.cancel_at is not None:
        sample.disconnected.set()
    if case in ("ok", "retry"):
        return sample, sample.metrics(start, headers, end)
    if case == "truncate":
        if (len(sample.chunks) != 3 or sample.chunks[:2] != [META, CONTENT[0]]
                or b'"error"' not in sample.chunks[-1] or sample.done is not None):
            raise ValueError("提交后截断未得到一条流内错误或含意外的完成标识")
    elif case != "cancel_retry" and not sample.closed.wait(5):
        raise TimeoutError(f"{case} 客户端断开后上游连接仍存在")
    return sample, None


def read_rows(path, count):
    # 服务在响应完成后追加账本。等到换行后再读取完整记录。
    deadline = now() + 5000
    while now() < deadline:
        data = path.read_bytes() if path.is_file() else b""
        if data.endswith(b"\n") and data.count(b"\n") >= count:
            return [json.loads(line) for line in data.splitlines()]
        time.sleep(0.01)
    raise TimeoutError(f"未等到第 {count} 条用量记录")


def connection_summary(sockets, source_port):
    listeners = [s for s in sockets if s["State"] == "Listen" and s["LocalPort"] == native.PORT]
    if len(listeners) != 1:
        raise ValueError("测量期间本轮网关没有独占测试监听")
    # TIME_WAIT 由系统持有，不能算作进程仍打开的请求连接。
    active = [s for s in sockets if s["State"] not in ("Listen", "TimeWait", "Closed", "Bound")]
    return {"client": [s["State"] for s in active if s["LocalPort"] == native.PORT],
            "upstream": [s["State"] for s in active if s["RemotePort"] == source_port]}


def resources(gateway, source_port):
    """仅在定时区间外取本轮进程快照。两次采样之间发生的变化无法从快照推断。"""
    if gateway.poll() is not None:
        raise RuntimeError("采集资源前测试网关已经退出")
    probe = r"""
        $ErrorActionPreference = 'Stop'
        $proc = Get-Process -Id ([int]$env:FIXTURE_PID)
        $tcp = @(Get-NetTCPConnection -OwningProcess $proc.Id |
            Select-Object LocalPort, RemotePort, @{Name='State';Expression={$_.State.ToString()}})
        $proc.Refresh()
        @{threads=$proc.Threads.Count; handles=$proc.HandleCount; sockets=$tcp} |
            ConvertTo-Json -Compress -Depth 4
    """
    start = now()
    try:
        output = subprocess.run(
            ["pwsh", "-NoProfile", "-NonInteractive", "-Command", probe],
            env=dict(os.environ, FIXTURE_PID=str(gateway.pid)), check=True, capture_output=True,
            encoding="utf-8", errors="replace", timeout=20, creationflags=subprocess.CREATE_NO_WINDOW)
    except subprocess.CalledProcessError as error:
        reason = (error.stderr or "").strip() or (error.stdout or "").strip() or "没有输出诊断信息"
        raise RuntimeError(f"资源快照失败，pwsh 退出码 {error.returncode}，{reason}") from error
    if gateway.poll() is not None:
        raise RuntimeError("采集资源时测试网关已经退出")
    data = json.loads(output.stdout)
    data.update(connection_summary(data.pop("sockets"), source_port))
    data["probe_ms"] = round(now() - start, 3)
    return data


def measure(server, root, rounds, gateway):
    timings = {"direct": [], "gateway": []}
    ledger = root / "usage.jsonl"
    snapshots = {"ready": resources(gateway, server.server_port)}
    for cycle in range(rounds + 1):
        for arm in ("direct", "gateway", "gateway", "direct"):
            sample, metrics = exchange(server, arm, "ok")
            if sample.attempts != 1:
                raise ValueError("正常样本出现额外尝试")
            if cycle:
                timings[arm].append(metrics)
    check_ledger(server.expected, read_rows(ledger, len(server.expected)))
    snapshots["ok"] = resources(gateway, server.server_port)
    for case in ("cancel_before", "cancel_after", "retry", "truncate", "cancel_retry"):
        sample, _ = exchange(server, "gateway", case)
        read_rows(ledger, len(server.expected))
        if case == "cancel_retry" and sample.attempts > 1 and not sample.closed.wait(5):
            raise TimeoutError("取消后发生重试，上游连接仍存在")
        snapshots[case] = resources(gateway, server.server_port)
    return timings, snapshots


def summarize(expected, timings, rows):
    by_model = check_ledger(expected, rows)
    faults = {}
    for model, sample in expected.items():
        case = sample.case
        if case == "ok":
            continue
        row = by_model[model]
        if sample.cancel_at is not None and (case != "cancel_retry" or sample.attempts > 1):
            if sample.close_at is None:
                raise ValueError(f"{case} 缺少取消后的上游关闭证据")
        elapsed = round(sample.close_at - sample.cancel_at, 3) if sample.close_at and sample.cancel_at else None
        late = [round(a - sample.cancel_at, 3) for a in sample.arrivals
                if sample.cancel_at is not None and a > sample.cancel_at]
        faults[case] = dict(attempts=sample.attempts, sent_after_cancel_ms=late,
                            cancel_to_close_ms=elapsed, wake_sent=sample.wake_sent,
                            content=len(sample.seen), done=sample.done is not None,
                            trace=[item["event"] for item in row["desktop_trace"]],
                            **{k: row[k] for k in ("status", "duration_ms", "input_tokens", "output_tokens",
                                                  "total_tokens", "estimated", "usage_source")})
    summary, rates = {}, {}
    for arm, samples in timings.items():
        summary[arm] = {k: percentiles([v for row in samples for v in row[k]] if k == "gaps_ms"
                                       else [row[k] for row in samples]) for k in samples[0]}
        # 用量事件明确声明了 4 个输出 Token。逐请求计算，计入首段等待和读完时间。
        rates[arm] = percentiles([4 * 1000 / row["end_ms"] for row in samples])
    return {"samples_per_arm": len(timings["gateway"]), "timings": timings, "summary_ms": summary,
            "output_tokens_per_second": rates, "cases": faults, "ledger_rows": len(rows)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gateway", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=50, help="每轮每组各两个请求，另有一轮预热")
    args = parser.parse_args()
    if os.name != "nt" or not 1 <= args.rounds <= 100:
        parser.error("仅限 Windows 隔离验收，每组 2 到 200 个样本")
    source = args.gateway.resolve(strict=True)
    context = run_context(source, args.rounds)
    parent = native.ROOT / "tmp/desktop-native"
    parent.mkdir(parents=True, exist_ok=True)
    run = Path(tempfile.mkdtemp(prefix="run-", dir=parent))
    print(f"本轮隔离目录 {run}", flush=True)
    native.verify_port_free(native.PORT)
    env = native.prepare(run, os.environ)
    binary = Path(shutil.copyfile(source, run / "um-gateway-candidate.exe"))
    with ExitStack() as stack:
        stack.callback(native.verify_port_free, native.PORT)
        server = stack.enter_context(FixtureServer())
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.shutdown)
        flags = native.gateway_args(run, server.server_port)
        root = instance_root(flags, run)
        gateway = stack.enter_context(native.child(binary, flags, env, run))
        native.probe("Ready", run, gateway=gateway)
        timings, snapshots = measure(server, root, args.rounds, gateway)
        native.probe("Ready", run, gateway=gateway)
        with closing(HTTPConnection(native.HOST, native.PORT, timeout=5)) as client:
            key = (root / "admin-control-token").read_text(encoding="ascii")
            client.request("POST", "/admin/shutdown", headers={"X-Admin-Control": key})
            with client.getresponse() as response:
                if response.status != 202 or gateway.wait(timeout=10):
                    raise RuntimeError("隔离网关未正常退出")
    rows = (root / "usage.jsonl").read_text(encoding="utf-8").splitlines()
    result = summarize(server.expected, timings, [json.loads(row) for row in rows])
    result["context"] = context
    result["resources"] = snapshots
    with binary.open("rb") as reader:
        result["sha256"] = hashlib.file_digest(reader, "sha256").hexdigest()
    (run / "stream.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps({k: v for k, v in result.items() if k != "timings"}, indent=2))


if __name__ == "__main__":
    main()
