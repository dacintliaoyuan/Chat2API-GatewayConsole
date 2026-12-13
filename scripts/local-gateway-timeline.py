#!/usr/bin/env python3
"""Read local 8000 evidence in a time window without probing either service."""

import argparse
from collections import Counter
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess

BEIJING = timezone(timedelta(hours=8))
ROOT = Path(__file__).resolve().parents[1]
WATCH_FIELDS = {"http_status", "reason", "previous", "status", "pids", "attempt", "boot_id", "old", "new", "source"}
WATCH_EVENTS = {
    "boot_changed",
    "desired_state_reset",
    "idle",
    "watching",
    "probe_failed",
    "probe_recovered",
    "auto_start",
    "auto_start_result",
    "no_restart",
}


def instant(value):
    if isinstance(value, datetime):
        return value.astimezone(BEIJING)
    if isinstance(value, (float, int)):
        return datetime.fromtimestamp(value / 1000 if value >= 10**12 else value, BEIJING)
    if not isinstance(value, str):
        raise ValueError("missing timestamp")
    # PowerShell can emit seven fractional digits, which ISO parsing accepts.
    at = datetime.fromisoformat(value)
    return at.replace(tzinfo=BEIJING) if at.tzinfo is None else at.astimezone(BEIJING)


def field(value):
    if value is None or isinstance(value, (int, float)):
        return value
    if isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9_.:,/|+-]{1,80}", value):
        return value
    return None


def select(row, *keys):
    return {key: field(row[key]) for key in keys if key in row}


class Timeline:
    def __init__(self, since, until):
        self.since = since
        self.until = until
        self.events = []
        self.sources = {}
        self.outcomes = Counter()

    def read(self, path):
        try:
            with path.open("rb") as source:
                self.sources[str(path)] = "read"
                yield from source
        except FileNotFoundError:
            self.sources[str(path)] = "missing"
        except OSError:
            self.sources[str(path)] = "unreadable"

    def json_lines(self, path, contains=None):
        for raw in self.read(path):
            if contains and contains not in raw:
                continue
            try:
                row = json.loads(raw)
            except (ValueError, UnicodeError):
                continue
            if isinstance(row, dict):
                yield row

    def document(self, path):
        try:
            row = json.loads(b"".join(self.read(path)))
        except (ValueError, UnicodeError):
            row = None
        if isinstance(row, dict):
            return row
        if self.sources.get(str(path)) == "read":
            self.sources[str(path)] = "invalid_json"
        return {}

    def window(self, value):
        try:
            at = instant(value)
        except (ValueError, OverflowError, OSError):
            return None
        return at if self.since <= at < self.until else None

    def add(self, value, source, event, **fields):
        at = self.window(value)
        if at is not None:
            self.events.append({"at": at.isoformat(timespec="milliseconds"), "source": source, "event": event, **fields})

    def operations(self, path):
        try:
            with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
                self.sources[str(path)] = "read"
                rows = db.execute(
                    "SELECT action,state,created_at,finished_at FROM operations "
                    "WHERE target='chat2api' AND action IN ('service.start','service.stop','service.restart') "
                    "AND created_at<? AND (created_at>=? OR finished_at>=?)",
                    (self.until.timestamp(), self.since.timestamp(), self.since.timestamp()),
                )
                for action, status, start, end in rows:
                    self.add(start, "console", action, phase="requested", status=field(status))
                    self.add(end, "console", action, phase="finished", status=field(status))
        except sqlite3.Error:
            self.sources[str(path)] = "unreadable" if path.exists() else "missing"


def collect(timeline, root, watch, magpie):
    data = root / "data"
    desired = timeline.document(watch / "chat2api-desired.json")
    timeline.add(desired.get("at_utc"), "desired_state", "intent", writer=field(desired.get("source")), **select(desired, "state", "start_outcome"))
    for path in sorted((watch / "chat2api-exits").glob("exit-*.json")):
        row = timeline.document(path)
        stop = row.get("stop_request")
        fields = select(row, "pid", "component", "exit_code_hex")
        timeline.add(row.get("exited_utc"), "process", "exit", stop=select(stop, "method", "source") if isinstance(stop, dict) else {}, **fields)
        timeline.add(row.get("started_utc"), "process", "start", **select(row, "pid", "component"))
    for raw in timeline.read(watch / "chat2api-watch.log"):
        line = raw.decode("utf-8", errors="replace").split(maxsplit=3)
        if len(line) < 3 or line[2] not in WATCH_EVENTS:
            continue
        fields = dict(re.findall(r"([a-z_]+)=([^\s;]+)", line[3])) if len(line) == 4 else {}
        timeline.add(line[0], "watch", line[2], **select(fields, *sorted(WATCH_FIELDS)))
    timeline.operations(data / "console-state.sqlite3")
    for row in timeline.json_lines(data / "login-history.jsonl"):
        details = select(row, "round", "driver", "trigger_source", "outcome", "reason", "upstream_status", "rejected_before_expiry_status")
        if row.get("ended_epoch") is not None:
            timeline.add(row["ended_epoch"], "login", "completed", **details)
        elif row.get("state") == "running" and row.get("submit_count") == 0:
            timeline.add(row.get("started_epoch"), "login", "started", **details)
    faults = timeline.document(data / "upstream-faults.json")
    history = faults.get("history")
    for row in [*(history if isinstance(history, list) else []), faults.get("active")]:
        if not isinstance(row, dict):
            continue
        fields = select(row, "classification", "upstream_status", "failures")
        fields["no_healthy_upstream"] = row.get("summary") == "no healthy upstream"
        timeline.add(row.get("started_epoch"), "upstream", "first_failure", **fields)
        timeline.add(row.get("last_epoch"), "upstream", "last_failure", **fields)
        timeline.add(row.get("recovered_epoch"), "upstream", "recovered", **fields, **select(row, "recovery_source", "recovery_status"))
    for path in sorted((root / "chat2api").glob("chat2api.log*")):
        if path.name != "chat2api.log" and not re.fullmatch(r"chat2api\.log\.\d+", path.name):
            continue
        for row in timeline.json_lines(path, b'"event"'):
            event = row.get("event")
            if event in ("request_summary", "upstream_chat_attempt"):
                timeline.add(row.get("time"), "gateway", event, **select(row, "request_id", "final", "duration_ms", "physical_attempts", "upstream_status", "reason", "transport_error"))
    for row in timeline.json_lines(data / "usage-chat2api.jsonl"):
        if timeline.window(row.get("time")):
            timeline.outcomes[f"ledger:{field(row.get('status'))}"] += 1
            if row.get("status") != "ok":
                timeline.add(row.get("time"), "ledger", "model_result", **select(row, "request_id", "status", "duration_ms", "first_token_ms"))
    for row in timeline.json_lines(magpie, b"127.0.0.1:8000"):
        if not re.match(r"^(?:https?://)?127\.0\.0\.1:8000(?:/|$)", str(row.get("host", ""))):
            continue
        try:
            end = instant(row.get("t")) + timedelta(milliseconds=row.get("ms") or 0)
        except (TypeError, ValueError, OverflowError, OSError):
            continue
        if timeline.window(end):
            timeline.outcomes[f"magpie:{field(row.get('status'))}"] += 1
            if str(row.get("status")) != "200":
                timeline.add(end.isoformat(), "magpie", "model_result", started_at=instant(row["t"]).isoformat(timespec="milliseconds"), **select(row, "rid", "status", "ms", "tries", "ttft_ms"))
    return select(desired, "state", "source", "start_outcome", "at_utc")


def query_windows_reboots(since, until):
    if os.name != "nt":
        return []
    ps = (
        f"$s=[datetimeoffset]::Parse('{since.isoformat()}').LocalDateTime;"
        f"$u=[datetimeoffset]::Parse('{until.isoformat()}').LocalDateTime;"
        "Get-WinEvent -FilterHashtable @{LogName='System';Id=1074,41,6008;StartTime=$s;EndTime=$u} "
        "-ErrorAction SilentlyContinue | ForEach-Object {"
        "[pscustomobject]@{at=$_.TimeCreated.ToString('o');id=$_.Id;provider=$_.ProviderName}"
        "} | ConvertTo-Json -Compress"
    )
    try:
        proc = subprocess.run(
            ["pwsh", "-NoProfile", "-Command", ps],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return []
    raw = proc.stdout.strip()
    if proc.returncode != 0 or not raw:
        return []
    try:
        parsed = json.loads(raw)
    except ValueError:
        return []
    rows = parsed if isinstance(parsed, list) else [parsed]
    out = []
    for row in rows:
        if not isinstance(row, dict):
            continue
        try:
            at = instant(row.get("at")).isoformat(timespec="seconds")
        except (ValueError, OverflowError, OSError):
            continue
        out.append({"at": at, "event_id": field(row.get("id")), "provider": field(row.get("provider"))})
    out.sort(key=lambda item: item["at"])
    return out


def collect_digest(root, watch, magpie, since, until, limit, include_win_events=True):
    timeline = Timeline(since, until)
    data = root / "data"
    desired = timeline.document(watch / "chat2api-desired.json")

    watch_transitions = []
    span = None

    def flush_span():
        nonlocal span
        if span is not None:
            watch_transitions.append(span)
            span = None

    for raw in timeline.read(watch / "chat2api-watch.log"):
        line = raw.decode("utf-8", errors="replace").split(maxsplit=3)
        if len(line) < 3 or line[2] not in WATCH_EVENTS:
            continue
        at = timeline.window(line[0])
        if at is None:
            continue
        at_s = at.isoformat(timespec="seconds")
        ev = line[2]
        fields = dict(re.findall(r"([a-z_]+)=([^\s;]+)", line[3])) if len(line) == 4 else {}
        clean = select(fields, *sorted(WATCH_FIELDS))
        if ev in ("probe_failed", "no_restart"):
            reason = clean.get("reason")
            http_status = clean.get("http_status")
            if span and (
                (span["event"] == "probe_failed" and ev == "no_restart")
                or (span["event"] == ev and span.get("reason") == reason and span.get("http_status") == http_status)
            ):
                span["end"] = at_s
                span["count"] += 1
            else:
                flush_span()
                span = {
                    "event": ev,
                    "start": at_s,
                    "end": at_s,
                    "count": 1,
                    "reason": reason,
                    "http_status": http_status,
                }
        else:
            flush_span()
            watch_transitions.append({"at": at_s, "event": ev, **clean})
    flush_span()

    faults_doc = timeline.document(data / "upstream-faults.json")
    fault_items = []
    history = faults_doc.get("history")
    for row in [*(history if isinstance(history, list) else []), faults_doc.get("active")]:
        if not isinstance(row, dict):
            continue
        started = timeline.window(row.get("started_epoch"))
        last = timeline.window(row.get("last_epoch"))
        recovered = timeline.window(row.get("recovered_epoch"))
        if not (started or last or recovered):
            continue
        fault_items.append({
            "started": instant(row["started_epoch"]).isoformat(timespec="seconds") if row.get("started_epoch") else None,
            "last": instant(row["last_epoch"]).isoformat(timespec="seconds") if row.get("last_epoch") else None,
            "recovered": instant(row["recovered_epoch"]).isoformat(timespec="seconds") if row.get("recovered_epoch") else None,
            "classification": field(row.get("classification")),
            "upstream_status": field(row.get("upstream_status")),
            "failures": field(row.get("failures")),
            "no_healthy_upstream": row.get("summary") == "no healthy upstream",
            "recovery_source": field(row.get("recovery_source")),
            "recovery_status": field(row.get("recovery_status")),
        })
    fault_items.sort(key=lambda item: item.get("started") or "")

    login_by_outcome = Counter()
    login_anomalies = []
    for row in timeline.json_lines(data / "login-history.jsonl"):
        if row.get("ended_epoch") is None:
            continue
        ended = timeline.window(row.get("ended_epoch"))
        if ended is None:
            continue
        outcome = field(row.get("outcome")) or "unknown"
        login_by_outcome[outcome] += 1
        started_ep = row.get("started_epoch")
        dur_s = round(row["ended_epoch"] - started_ep, 1) if isinstance(started_ep, (int, float)) else None
        up_status = field(row.get("upstream_status"))
        if outcome != "restored" or (dur_s is not None and dur_s >= 60.0) or (outcome == "restored" and up_status not in (None, 200)):
            login_anomalies.append({
                "started": instant(started_ep).isoformat(timespec="seconds") if started_ep else None,
                "ended": ended.isoformat(timespec="seconds"),
                "duration_s": dur_s,
                "round": field(row.get("round")),
                "trigger": field(row.get("trigger_source")),
                "outcome": outcome,
                "reason": field(row.get("reason")),
                "upstream_status": up_status,
            })

    gw_error_counts = Counter()
    gw_error_samples = []
    for path in sorted((root / "chat2api").glob("chat2api.log*")):
        if path.name != "chat2api.log" and not re.fullmatch(r"chat2api\.log\.\d+", path.name):
            continue
        for row in timeline.json_lines(path, b'"request_summary"'):
            if row.get("event") != "request_summary":
                continue
            at = timeline.window(row.get("time"))
            if at is None:
                continue
            final = field(row.get("final"))
            if final in (None, "ok", "completed", "success"):
                continue
            attempts = field(row.get("physical_attempts"))
            gw_error_counts[f"{final}|attempts={attempts}"] += 1
            gw_error_samples.append({
                "at": at.isoformat(timespec="seconds"),
                "final": final,
                "duration_ms": field(row.get("duration_ms")),
                "physical_attempts": attempts,
                "request_id": field(row.get("request_id")),
            })
    gw_error_samples.sort(key=lambda item: item["at"])

    ledger_outcomes = Counter()
    for row in timeline.json_lines(data / "usage-chat2api.jsonl"):
        if timeline.window(row.get("time")):
            ledger_outcomes[str(field(row.get("status")) or "unknown")] += 1

    magpie_by_status = Counter()
    magpie_fail_hours = Counter()
    for row in timeline.json_lines(magpie, b"127.0.0.1:8000"):
        if not re.match(r"^(?:https?://)?127\.0\.0\.1:8000(?:/|$)", str(row.get("host", ""))):
            continue
        try:
            end = instant(row.get("t")) + timedelta(milliseconds=row.get("ms") or 0)
        except (TypeError, ValueError, OverflowError, OSError):
            continue
        if not timeline.window(end):
            continue
        status = str(field(row.get("status")))
        magpie_by_status[status] += 1
        if status != "200":
            magpie_fail_hours[f"{end.strftime('%Y-%m-%d %H')}|status={status}"] += 1

    console_failed_counts = Counter()
    console_failed_recent = []
    db_path = data / "console-state.sqlite3"
    try:
        db = sqlite3.connect(db_path.as_uri() + "?mode=ro", uri=True)
        try:
            timeline.sources[str(db_path)] = "read"
            rows = db.execute(
                "SELECT action, target, state, created_at, error_json FROM operations "
                "WHERE created_at >= ? AND created_at < ? AND state != 'succeeded' "
                "ORDER BY created_at ASC",
                (since.timestamp(), until.timestamp()),
            )
            for action, target, state, created_at, error_json in rows:
                err_code = None
                if isinstance(error_json, str) and error_json.strip():
                    try:
                        parsed_err = json.loads(error_json)
                        if isinstance(parsed_err, dict):
                            err_code = field(parsed_err.get("code"))
                    except ValueError:
                        err_code = None
                act = field(action) or "unknown"
                code_key = err_code or field(state) or "failed"
                console_failed_counts[f"{act}|{code_key}"] += 1
                at = timeline.window(created_at)
                if at is not None:
                    console_failed_recent.append({
                        "at": at.isoformat(timespec="seconds"),
                        "action": act,
                        "target": field(target),
                        "state": field(state),
                        "error_code": err_code,
                    })
        finally:
            db.close()
    except sqlite3.Error:
        timeline.sources[str(db_path)] = "unreadable" if db_path.exists() else "missing"

    return {
        "mode": "digest",
        "since": since.isoformat(),
        "until": until.isoformat(),
        "current_intent": select(desired, "state", "source", "start_outcome", "at_utc", "boot_id"),
        "windows_reboots": query_windows_reboots(since, until) if include_win_events else [],
        "watch_transitions": watch_transitions[-limit:],
        "upstream_faults": fault_items[-limit:],
        "login_rounds": {
            "by_outcome": dict(login_by_outcome),
            "anomalies": login_anomalies[-limit:],
        },
        "gateway_errors": {
            "counts": dict(gw_error_counts),
            "recent": gw_error_samples[-limit:],
        },
        "ledger_outcomes": dict(ledger_outcomes),
        "magpie_errors": {
            "by_status": dict(magpie_by_status),
            "non_200_by_hour": dict(sorted(magpie_fail_hours.items())[-limit:]),
        },
        "console_failed_ops": {
            "counts": dict(console_failed_counts),
            "recent": console_failed_recent[-limit:],
        },
        "sources": timeline.sources,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--since", type=instant, help="ISO 时间，省略时区时按北京时间（非 --digest 时必填）")
    parser.add_argument("--until", type=instant, default=datetime.now(BEIJING))
    parser.add_argument("--digest", action="store_true", help="输出跨天脱敏体检摘要（折叠 watch、重启、故障、登录与失败计数）")
    parser.add_argument("--days", type=float, default=7.0, help="配合 --digest 省略 --since 时向前追溯的天数，默认 7")
    parser.add_argument("--no-win-events", action="store_true", help="跳过 Windows 系统重启事件查询")
    parser.add_argument("--limit", type=int, default=100, help="保留最新 N 条事件或摘要样本，汇总仍覆盖窗口内全部记录")
    default_watch = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "SelfUseAI/ai-gateway/watch"
    parser.add_argument("--watch-dir", type=Path, default=Path(os.environ.get("SELFUSEAI_GATEWAY_WATCH_DIR") or default_watch))
    parser.add_argument("--root", type=Path, default=ROOT, help=argparse.SUPPRESS)
    parser.add_argument("--magpie-log", type=Path, default=Path.home() / ".config/magpie/usage.jsonl", help=argparse.SUPPRESS)
    args = parser.parse_args()
    since = args.since
    if since is None:
        if not args.digest:
            parser.error("未指定 --digest 时必须提供 --since")
        if args.days <= 0:
            parser.error("--days 必须为正数")
        since = args.until - timedelta(days=args.days)
    if args.limit < 1 or since >= args.until:
        parser.error("时间窗起点必须早于终点，且 --limit 必须为正数")
    if args.digest:
        payload = collect_digest(
            args.root,
            args.watch_dir,
            args.magpie_log,
            since,
            args.until,
            args.limit,
            include_win_events=not args.no_win_events,
        )
        print(json.dumps(payload, ensure_ascii=True, indent=2))
        return
    timeline = Timeline(since, args.until)
    current = collect(timeline, args.root, args.watch_dir, args.magpie_log)
    events = sorted(timeline.events, key=lambda event: event["at"])
    print(json.dumps({
        "since": since.isoformat(), "until": args.until.isoformat(),
        "current_intent": current, "outcomes": dict(timeline.outcomes),
        "events_matched": len(events), "events": events[-args.limit:], "sources": timeline.sources,
    }, ensure_ascii=True, indent=2))


if __name__ == "__main__":
    main()
