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

BEIJING = timezone(timedelta(hours=8))
ROOT = Path(__file__).resolve().parents[1]
WATCH_FIELDS = {"http_status", "reason", "previous", "status", "pids", "attempt"}
WATCH_EVENTS = {"idle", "watching", "probe_failed", "probe_recovered", "auto_start", "auto_start_result", "no_restart"}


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
    if isinstance(value, str) and re.fullmatch(r"[A-Za-z0-9_.:,/-]{1,64}", value):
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--since", type=instant, required=True, help="ISO 时间，省略时区时按北京时间")
    parser.add_argument("--until", type=instant, default=datetime.now(BEIJING))
    parser.add_argument("--limit", type=int, default=100, help="保留最新 N 条事件，汇总仍覆盖窗口内全部记录")
    default_watch = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "SelfUseAI/ai-gateway/watch"
    parser.add_argument("--watch-dir", type=Path, default=Path(os.environ.get("SELFUSEAI_GATEWAY_WATCH_DIR") or default_watch))
    args = parser.parse_args()
    if args.limit < 1 or args.since >= args.until:
        parser.error("时间窗起点必须早于终点，且 --limit 必须为正数")
    timeline = Timeline(args.since, args.until)
    current = collect(timeline, ROOT, args.watch_dir, Path.home() / ".config/magpie/usage.jsonl")
    events = sorted(timeline.events, key=lambda event: event["at"])
    print(json.dumps({
        "since": args.since.isoformat(), "until": args.until.isoformat(),
        "current_intent": current, "outcomes": dict(timeline.outcomes),
        "events_matched": len(events), "events": events[-args.limit:], "sources": timeline.sources,
    }, ensure_ascii=True, indent=2))


if __name__ == "__main__":
    main()
